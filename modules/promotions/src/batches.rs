//! Sinh mã dùng một lần hàng loạt, trong một job nền: mỗi transaction một phần, nên máy chủ dừng giữa chừng thì lượt sau làm tiếp đúng chỗ.
//!
//! Mỗi ký tự lấy 5 bit từ nguồn ngẫu nhiên của hệ điều hành. Ít nhất 10 ký tự là 50 bit: với một triệu mã đang sống, mỗi lần đoán trúng cỡ một phần tỉ, mà mỗi người chỉ được đoán
//! 20 lần một giờ (`guard.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::secret::random_token;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::codes::{CODE_MAX, CodeTerms, USES_MAX, code_row, normalized, takes_codes};
use crate::entity::{Batch, Code, Program, batch_status, status};
use crate::errors::{batch_not_found, program_not_found};
use crate::events::{CodesGenerated, program_subject};
use crate::permissions::{CODES_MANAGE, PROMOTIONS_READ};
use crate::service::{Maker, PromotionService, UNIT, lock_program};
use crate::text;

/// 32 ký tự, không có I, O, 0, 1: đọc qua điện thoại hay chép từ giấy không nhầm.
const ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const LENGTH_MIN: i64 = 10;
const LENGTH_MAX: i64 = 20;
const LENGTH: i32 = 12;
const PREFIX_MAX: usize = 12;
// Mã sinh ra phải là mã người ta đặt được.
const _: () = assert!(PREFIX_MAX + 20 <= CODE_MAX);
const BATCH_MAX: i64 = 100_000;
const CODES_MAX: i64 = 1_000_000;
const CHUNK: i64 = 500;

/// `length` ký tự ngẫu nhiên đều nhau.
pub(crate) fn random(length: usize) -> Result<String, Error> {
    // 3 byte ra đúng 4 ký tự base64url, mỗi ký tự mang 6 bit ngẫu nhiên; bỏ một bit còn 5, vừa một ký tự của bảng 32.
    let raw = random_token(length.div_ceil(4) * 3)?;
    let mut code = String::with_capacity(length);
    for byte in raw.bytes().take(length) {
        let value = BASE64URL.iter().position(|one| *one == byte);
        let value = value.ok_or_else(|| Error::internal("a random token is not base64url"))?;
        code.push(char::from(ALPHABET[value % ALPHABET.len()]));
    }
    Ok(code)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BatchInput {
    pub program_id: Uuid,
    pub key: String,
    pub quantity: i64,
    pub prefix: Option<String>,
    pub length: Option<i32>,
    pub max_uses: Option<i64>,
    pub expires_at: Option<Timestamp>,
}

/// Sinh nốt mã của `batch_id`.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct MakeCodes {
    batch_id: Uuid,
}

impl Job for MakeCodes {
    const KIND: &'static str = "promotions.make_codes";
}

impl PromotionService {
    /// Đặt một lần sinh mã. Cùng `key` cho cùng chương trình: trả lại lần đã đặt, không sinh thêm.
    pub(crate) async fn create_batch(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: BatchInput,
    ) -> Result<Batch, Error> {
        self.program_for(tenant, principal, &CODES_MANAGE, input.program_id).await?;
        let mut problems = Vec::new();
        let found = &mut problems;
        let key = text::key("key", &input.key, found);
        text::range("quantity", input.quantity, 1, BATCH_MAX, found);
        let length = input.length.unwrap_or(LENGTH);
        text::range("length", length.into(), LENGTH_MIN, LENGTH_MAX, found);
        let prefix = normalized(input.prefix.as_deref().unwrap_or_default());
        let plain = prefix.chars().all(|one| one.is_ascii_uppercase() || one.is_ascii_digit());
        if !plain || prefix.len() > PREFIX_MAX {
            found.push(
                FieldError::new(
                    "prefix",
                    "format",
                    "must be at most {max} letters A to Z and digits",
                )
                .with_param("max", PREFIX_MAX),
            );
        }
        let max_uses = input.max_uses.unwrap_or(1);
        text::range("max_uses", max_uses, 1, USES_MAX, found);
        text::finish(problems)?;
        let (maker, now) = (Maker::of(principal), Timestamp::now());
        let row = &Batch {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            program_id: input.program_id,
            key,
            wanted: input.quantity,
            made: 0,
            prefix,
            length,
            max_uses,
            expires_at: input.expires_at,
            status: batch_status::QUEUED.to_owned(),
            created_by: maker.id,
            created_by_kind: maker.kind,
            created_at: now,
            updated_at: now,
        };
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            // Khoá chương trình: hai lệnh cùng `key` gửi cùng lúc thì lệnh sau thấy dòng của lệnh trước.
            let program = lock_program(&transaction, row.program_id).await?;
            let (permission, org) = (&CODES_MANAGE, program.org_id);
            UNIT.require_write_at(principal, &transaction, permission, org, program_not_found)
                .await?;
            let find = transaction.find::<Batch>().filter(Batch::PROGRAM_ID.eq(program.id));
            if let Some(known) = find.filter(Batch::KEY.eq(row.key.clone())).one().await? {
                let asked = |one: &Batch| {
                    (one.wanted, one.prefix.clone(), one.length, one.max_uses, one.expires_at)
                };
                if asked(&known) == asked(row) {
                    return Ok(known);
                }
                return Err(Error::conflict(
                    "promotions.batch_key_used",
                    "This `key` was already used for another batch of codes of this promotion.",
                ));
            }
            takes_codes(&program)?;
            let find = transaction.find::<Code>().filter(Code::PROGRAM_ID.eq(program.id));
            let waiting = transaction.find::<Batch>().filter(Batch::PROGRAM_ID.eq(program.id));
            let waiting = waiting.filter(Batch::STATUS.eq(batch_status::QUEUED.to_owned()));
            let waiting = waiting.all().await?;
            let coming: i64 = waiting.iter().map(|one| one.wanted - one.made).sum();
            if find.count().await? + coming + row.wanted > CODES_MAX {
                return Err(Error::conflict(
                    "promotions.too_many_codes",
                    "A promotion has at most {max} codes. Make another promotion for more.",
                )
                .with_param("max", CODES_MAX));
            }
            transaction.insert(row.clone()).exec().await?;
            let job = MakeCodes { batch_id: row.id };
            self.jobs.enqueue(&transaction, tenant, &job, options(row.id)).await?;
            transaction.commit().await?;
            Ok(row.clone())
        };
        tenant.db().write_with_retry(work).await
    }

    pub(crate) async fn list_batches(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        program: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Batch>, Error> {
        let no_owner: Option<Col<Program, Uuid>> = None;
        let allowed = principal.scope(&PROMOTIONS_READ, Program::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let programs = read.sub(Program::ID).filter(allowed);
        let mut find = read.find::<Batch>().filter(Batch::PROGRAM_ID.in_sub(programs));
        if let Some(program) = program {
            find = find.filter(Batch::PROGRAM_ID.eq(program));
        }
        find.page(Batch::ID, page).await
    }

    pub(crate) async fn get_batch(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Batch, Error> {
        let no_owner: Option<Col<Program, Uuid>> = None;
        let allowed = principal.scope(&PROMOTIONS_READ, Program::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let programs = read.sub(Program::ID).filter(allowed);
        let find = read.find::<Batch>().filter(Batch::ID.eq(id));
        find.filter(Batch::PROGRAM_ID.in_sub(programs)).one().await?.ok_or_else(batch_not_found)
    }

    /// Sinh thêm một phần. `false`: đã đủ, hay lần sinh không còn ở khách này.
    async fn make_some(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = || transaction.find::<Batch>().filter(Batch::ID.eq(id));
            let Some(seen) = find().one().await? else { return Ok(false) };
            // Khoá chương trình trước, như mọi lệnh khác: bản nháp đang bị xoá thì đợi rồi thấy nó không còn, không để lại mã mồ côi.
            let locked = transaction.find::<Program>().filter(Program::ID.eq(seen.program_id));
            let Some(program) = locked.for_update().one().await? else { return Ok(false) };
            let Some(batch) = find().for_update().one().await? else { return Ok(false) };
            if batch.status == batch_status::DONE {
                return Ok(false);
            }
            if program.status == status::ENDED {
                // Chương trình đã đóng hẳn: mã sinh thêm không mở được gì.
                let update = transaction.update::<Batch>();
                let update = update.set(Batch::STATUS, batch_status::DONE.to_owned());
                let update = update.set(Batch::UPDATED_AT, Timestamp::now());
                update.filter(Batch::ID.eq(id)).exec().await?;
                transaction.commit().await?;
                return Ok(false);
            }
            let count = (batch.wanted - batch.made).min(CHUNK);
            let length = usize::try_from(batch.length).map_err(Error::internal)?;
            let maker = Maker { id: batch.created_by, kind: batch.created_by_kind.clone() };
            let terms = CodeTerms {
                max_uses: Some(batch.max_uses),
                max_uses_per_buyer: None,
                expires_at: batch.expires_at,
                active: true,
                note: None,
            };
            let mut rows = Vec::new();
            for _ in 0..count {
                let code = format!("{}{}", batch.prefix, random(length)?);
                let row = code_row(tenant, &maker, batch.program_id, code, &terms);
                rows.push(Code { batch_id: Some(id), ..row });
            }
            // Trùng một mã đã có thì cả phần này bị bỏ và job chạy lại với mã khác; cỡ một phần tỉ, nên không dò từng mã.
            transaction.insert_many(rows).exec().await?;
            let made = batch.made + count;
            let done = made >= batch.wanted;
            let now_is = if done { batch_status::DONE } else { batch_status::QUEUED };
            let update = transaction.update::<Batch>();
            let update = update
                .set(Batch::MADE, made)
                .set(Batch::STATUS, now_is.to_owned())
                .set(Batch::UPDATED_AT, Timestamp::now());
            update.filter(Batch::ID.eq(id)).exec().await?;
            if done {
                let event = CodesGenerated::of(&Batch { made, ..batch.clone() });
                let subject = program_subject(batch.program_id);
                let actor = Actor::system();
                self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            }
            transaction.commit().await?;
            Ok(!done)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Lần sinh còn dở ở khách này được xếp lại: sau tách / gộp, job không đi theo dữ liệu.
    pub(crate) async fn resume_batches(&self, tenant: &TenantContext) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let find = transaction.find::<Batch>();
        let find = find.filter(Batch::STATUS.eq(batch_status::QUEUED.to_owned()));
        for (batch_id,) in find.order_asc(Batch::ID).select((Batch::ID,)).all().await? {
            let job = MakeCodes { batch_id };
            self.jobs.enqueue(&transaction, tenant, &job, options(batch_id)).await?;
        }
        transaction.commit().await
    }
}

fn options(id: Uuid) -> EnqueueOptions {
    EnqueueOptions::default().unique_while_pending(format!("{}:{id}", MakeCodes::KIND))
}

pub(crate) struct Generator(pub(crate) Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Generator {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let MakeCodes { batch_id } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        while self.0.make_some(tenant, batch_id).await? {}
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;

    #[test]
    fn ma_ngau_nhien_deu_va_khong_trung() {
        let codes: Vec<String> = (0..2_000).map(|_| random(12).unwrap()).collect();
        assert!(codes.iter().all(|code| code.len() == 12 && normalized(code) == *code));
        assert_eq!(codes.iter().collect::<BTreeSet<_>>().len(), codes.len());
        let mut seen: BTreeMap<char, u32> = BTreeMap::new();
        codes
            .iter()
            .flat_map(|code| code.chars())
            .for_each(|one| *seen.entry(one).or_default() += 1);
        // 24.000 ký tự trên 32 chữ: trung bình 750, lệch chuẩn 27. Lệch 8 lần chừng đó thì không phải do may rủi.
        assert_eq!(seen.len(), 32);
        assert!(seen.values().all(|count| (530..970).contains(count)), "{seen:?}");
        for length in [10, 11, 13, 20] {
            assert_eq!(random(length).unwrap().len(), length);
        }
    }
}
