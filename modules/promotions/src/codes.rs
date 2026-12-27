//! Mã giảm giá: chuẩn hoá, thêm, sửa, tìm. Sinh hàng loạt ở `batches.rs`.
//!
//! Mã lưu nguyên chữ, không băm: cửa hàng phải in, gửi và tra lại được. Vì vậy ai đọc được mã cần quyền riêng (`promotions.codes.read`), mã không bao giờ vào log, event, địa chỉ
//! request hay câu báo lỗi.

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Col, Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::entity::{Code, Program, Use, status, trigger};
use crate::errors::{code_not_found, program_finished, program_not_found};
use crate::events::{CodeChanged, CodeSnapshot, program_subject};
use crate::permissions::{CODES_MANAGE, CODES_READ};
use crate::service::{Maker, PromotionService, UNIT, lock_program, next_version, unchanged};
use crate::text;

pub(crate) const CODE_MIN: usize = 3;
pub(crate) const CODE_MAX: usize = 40;
pub(crate) const USES_MAX: i64 = 1_000_000_000;

/// Mã như người ta gõ hay dán thành mã như đã lưu: chữ hoa, chữ rộng của bàn phím Á Đông về chữ thường dùng, bỏ khoảng trắng, mọi kiểu gạch ngang và ký tự không nhìn thấy mà trang
/// web, tin nhắn hay kèm vào.
pub(crate) fn normalized(raw: &str) -> String {
    let dash = |one: char| {
        matches!(one, '-' | '\u{2010}'..='\u{2015}' | '\u{2212}' | '\u{fe58}' | '\u{fe63}')
    };
    let narrow = |one: char| match one {
        '\u{ff01}'..='\u{ff5e}' => u32::from(one).checked_sub(0xfee0).and_then(char::from_u32),
        _ => None,
    };
    let plain = raw.chars().map(|one| narrow(one).unwrap_or(one));
    let kept = plain.filter(|one| !one.is_whitespace() && !dash(*one) && !text::is_hidden(*one));
    kept.flat_map(char::to_uppercase).collect()
}

/// Mã đã bỏ: chữ của nó được thay bằng thứ này, có gạch ngang nên không ai gõ ra được. Dòng ở lại vì lượt dùng còn trỏ tới.
fn removed_text(id: Uuid) -> String {
    format!("-{}", id.simple())
}

pub(crate) fn is_removed(code: &Code) -> bool {
    code.code.starts_with('-')
}

/// Mã người ta đặt: 3–40 chữ cái không dấu và chữ số.
pub(crate) fn check_code(field: &str, raw: &str, problems: &mut Vec<FieldError>) -> String {
    let code = normalized(raw);
    let plain = code.chars().all(|one| one.is_ascii_uppercase() || one.is_ascii_digit());
    if !plain || code.len() < CODE_MIN || code.len() > CODE_MAX {
        problems.push(
            FieldError::new(
                field,
                "format",
                "must be {min} to {max} letters A to Z and digits; spaces, dashes and case do not matter",
            )
            .with_param("min", CODE_MIN)
            .with_param("max", CODE_MAX),
        );
    }
    code
}

/// Mã dùng được mấy lần, tới khi nào.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CodeTerms {
    pub max_uses: Option<i64>,
    pub max_uses_per_buyer: Option<i64>,
    pub expires_at: Option<Timestamp>,
    pub active: bool,
    pub note: Option<String>,
}

pub(crate) fn check_terms(input: CodeTerms, problems: &mut Vec<FieldError>) -> CodeTerms {
    for (field, value) in
        [("max_uses", input.max_uses), ("max_uses_per_buyer", input.max_uses_per_buyer)]
    {
        if let Some(value) = value {
            text::range(field, value, 1, USES_MAX, problems);
        }
    }
    CodeTerms { note: text::optional("note", input.note.as_deref(), 200, problems), ..input }
}

/// Chương trình `program` còn nhận mã mới.
pub(crate) fn takes_codes(program: &Program) -> Result<(), Error> {
    if program.status == status::ENDED {
        return Err(program_finished());
    }
    if program.trigger != trigger::CODE {
        return Err(Error::conflict(
            "promotions.program_needs_no_code",
            "This promotion applies by itself: its `trigger` is not `code`.",
        ));
    }
    Ok(())
}

pub(crate) fn code_exists() -> Error {
    Error::conflict(
        "promotions.code_exists",
        "This code is already in use. Codes are unique in the whole organization, so choose another one.",
    )
}

pub(crate) fn code_row(
    tenant: &TenantContext,
    maker: &Maker,
    program: Uuid,
    code: String,
    terms: &CodeTerms,
) -> Code {
    let now = Timestamp::now();
    Code {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        program_id: program,
        batch_id: None,
        code,
        max_uses: terms.max_uses,
        max_uses_per_buyer: terms.max_uses_per_buyer,
        used_count: 0,
        expires_at: terms.expires_at,
        active: terms.active,
        note: terms.note.clone(),
        created_by: maker.id,
        created_by_kind: maker.kind.clone(),
        created_at: now,
        updated_at: now,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CodeFilter {
    pub program_id: Option<Uuid>,
    pub batch_id: Option<Uuid>,
    pub active: Option<bool>,
    pub used: Option<bool>,
}

impl PromotionService {
    /// Chương trình `id` để làm việc với mã của nó: không đọc được thì 404, đọc được mà thiếu quyền thì 403.
    pub(crate) async fn program_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &ScopedPermission,
        id: Uuid,
    ) -> Result<Program, Error> {
        let read = tenant.db().read_latest();
        let row = read.find::<Program>().filter(Program::ID.eq(id)).one().await?;
        let row = row.ok_or_else(program_not_found)?;
        UNIT.require_at(principal, &read, permission, row.org_id, program_not_found).await?;
        Ok(row)
    }

    /// Mã của mọi chương trình mà người gọi đọc được mã.
    pub(crate) async fn list_codes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &CodeFilter,
        page: &PageRequest,
    ) -> Result<Page<Code>, Error> {
        let no_owner: Option<Col<Program, Uuid>> = None;
        let allowed = principal.scope(&CODES_READ, Program::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let programs = read.sub(Program::ID).filter(allowed);
        let mut find = read.find::<Code>().filter(Code::PROGRAM_ID.in_sub(programs));
        if let Some(program) = filter.program_id {
            find = find.filter(Code::PROGRAM_ID.eq(program));
        }
        if let Some(batch) = filter.batch_id {
            find = find.filter(Code::BATCH_ID.eq(Some(batch)));
        }
        if let Some(active) = filter.active {
            find = find.filter(Code::ACTIVE.eq(active));
        }
        find = match filter.used {
            Some(true) => find.filter(Code::USED_COUNT.gt(0)),
            Some(false) => find.filter(Code::USED_COUNT.eq(0)),
            None => find,
        };
        find.page(Code::ID, page).await
    }

    pub(crate) async fn get_code(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Code, Error> {
        self.code_where(tenant, principal, Code::ID.eq(id)).await
    }

    /// Tìm mã `raw` như khách đọc qua điện thoại.
    pub(crate) async fn find_code(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        raw: &str,
    ) -> Result<Code, Error> {
        self.code_where(tenant, principal, Code::CODE.eq(normalized(raw))).await
    }

    async fn code_where(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        which: autoxide_kernel::db::Cond<Code>,
    ) -> Result<Code, Error> {
        let no_owner: Option<Col<Program, Uuid>> = None;
        let allowed = principal.scope(&CODES_READ, Program::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let programs = read.sub(Program::ID).filter(allowed);
        let find = read.find::<Code>().filter(which).filter(Code::PROGRAM_ID.in_sub(programs));
        find.one().await?.ok_or_else(code_not_found)
    }

    pub(crate) async fn create_code(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        program: Uuid,
        code: &str,
        terms: CodeTerms,
    ) -> Result<Code, Error> {
        self.program_for(tenant, principal, &CODES_MANAGE, program).await?;
        let mut problems = Vec::new();
        let code = check_code("code", code, &mut problems);
        let terms = check_terms(terms, &mut problems);
        text::finish(problems)?;
        let row = &code_row(tenant, &Maker::of(principal), program, code, &terms);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            self.add_code(&transaction, tenant, principal, row).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        Ok(row.clone())
    }

    /// Ghi một mã mới trong transaction của bên gọi; nhập file cũng đi qua đây.
    pub(crate) async fn add_code(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        row: &Code,
    ) -> Result<(), Error> {
        let program = lock_program(transaction, row.program_id).await?;
        let (permission, org) = (&CODES_MANAGE, program.org_id);
        UNIT.require_write_at(principal, transaction, permission, org, program_not_found).await?;
        takes_codes(&program)?;
        // Hỏi trước cho câu trả lời rõ ràng; index duy nhất mới là chốt khi hai lệnh cùng thêm một mã.
        let taken = transaction.find::<Code>().filter(Code::CODE.eq(row.code.clone()));
        if taken.exists().await? {
            return Err(code_exists());
        }
        let added = transaction.insert(row.clone()).exec().await;
        added.map_err(|error| if is_unique_violation(&error) { code_exists() } else { error })?;
        let event = CodeChanged(Change::created(CodeSnapshot::of(row)));
        let (actor, subject) = (Actor::from(principal), program_subject(program.id));
        self.outbox.record(transaction, tenant, actor, subject, &event).await
    }

    /// Đổi điều kiện của một mã, tắt hay bật lại nó. Bản thân mã không đổi được: người mua đã cầm nó.
    pub(crate) async fn update_code(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        terms: CodeTerms,
        expected: Option<Timestamp>,
    ) -> Result<Code, Error> {
        let program_id = self.program_of_code(tenant, principal, id).await?;
        let mut problems = Vec::new();
        let terms = &check_terms(terms, &mut problems);
        text::finish(problems)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let program = lock_program(&transaction, program_id).await.map_err(hide_code)?;
            let (permission, org) = (&CODES_MANAGE, program.org_id);
            UNIT.require_write_at(principal, &transaction, permission, org, code_not_found).await?;
            let find = transaction.find::<Code>().filter(Code::ID.eq(id)).for_update();
            let before = find.one().await?.filter(|row| !is_removed(row));
            let before = before.ok_or_else(code_not_found)?;
            unchanged(expected, before.updated_at)?;
            let after = Code {
                max_uses: terms.max_uses,
                max_uses_per_buyer: terms.max_uses_per_buyer,
                expires_at: terms.expires_at,
                active: terms.active,
                note: terms.note.clone(),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            let update = transaction.update::<Code>();
            let update = update
                .set(Code::MAX_USES, after.max_uses)
                .set(Code::MAX_USES_PER_BUYER, after.max_uses_per_buyer)
                .set(Code::EXPIRES_AT, after.expires_at)
                .set(Code::ACTIVE, after.active)
                .set(Code::NOTE, after.note.clone())
                .set(Code::UPDATED_AT, after.updated_at);
            update.filter(Code::ID.eq(id)).exec().await?;
            let change = Change::updated(CodeSnapshot::of(&before), CodeSnapshot::of(&after));
            let (actor, subject) = (Actor::from(principal), program_subject(program.id));
            let event = CodeChanged(change);
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Bỏ hẳn mã `id`: không ai dùng được nữa và chữ của nó trống cho người khác, kể cả khi chương trình đã đóng (hai khách cùng có một mã thì phải bỏ một bên mới gộp được). Đã có đơn dùng thì
    /// dòng ở lại, không còn chữ.
    pub(crate) async fn remove_code(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let program_id = self.program_of_code(tenant, principal, id).await?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let program = lock_program(&transaction, program_id).await.map_err(hide_code)?;
            let (permission, org) = (&CODES_MANAGE, program.org_id);
            UNIT.require_write_at(principal, &transaction, permission, org, code_not_found).await?;
            let find = transaction.find::<Code>().filter(Code::ID.eq(id)).for_update();
            let before = find.one().await?.filter(|row| !is_removed(row));
            let before = before.ok_or_else(code_not_found)?;
            unchanged(expected, before.updated_at)?;
            let uses = transaction.find::<Use>().filter(Use::CODE_ID.eq(Some(id)));
            if uses.exists().await? {
                let update = transaction.update::<Code>();
                let update = update
                    .set(Code::CODE, removed_text(id))
                    .set(Code::ACTIVE, false)
                    .set(Code::UPDATED_AT, next_version(before.updated_at));
                update.filter(Code::ID.eq(id)).exec().await?;
            } else {
                transaction.delete::<Code>().filter(Code::ID.eq(id)).exec().await?;
            }
            let event = CodeChanged(Change::deleted(CodeSnapshot::of(&before)));
            let (actor, subject) = (Actor::from(principal), program_subject(program.id));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Chương trình của mã `id`, khi người gọi được sửa mã của nó.
    async fn program_of_code(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Uuid, Error> {
        let read = tenant.db().read_latest();
        let seen = read.find::<Code>().filter(Code::ID.eq(id)).one().await?;
        let program = seen.ok_or_else(code_not_found)?.program_id;
        let found = self.program_for(tenant, principal, &CODES_MANAGE, program).await;
        found.map(|row| row.id).map_err(hide_code)
    }

    /// Người gọi đọc được mã của chương trình `program` không: người chỉ được thêm, sửa mã thì câu trả lời của lệnh sửa không được đọc mã hộ họ.
    pub(crate) async fn may_read_codes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        program: Uuid,
    ) -> Result<bool, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Program>().filter(Program::ID.eq(program));
        let Some(program) = find.one().await? else { return Ok(false) };
        scope::allows(principal, &read, &CODES_READ, program.org_id).await
    }
}

fn hide_code(error: Error) -> Error {
    if error.code() == "promotions.program_not_found" { code_not_found() } else { error }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ma_go_kieu_nao_cung_ra_mot() {
        for raw in [
            "TET2027",
            "tet2027",
            " Tet 20 27 ",
            "tet-2027",
            "\u{a0}TET\t2027\n",
            "TET2027\u{200b}",
            "\u{feff}TET2027",
            "TET\u{2013}2027",
            "TET\u{2011}2027",
            "\u{ff34}\u{ff25}\u{ff34}２０２７",
        ] {
            assert_eq!(normalized(raw), "TET2027", "{raw:?}");
        }
        let good = |raw: &str| {
            let mut problems = Vec::new();
            check_code("code", raw, &mut problems);
            problems.is_empty()
        };
        assert!(good("abc") && good(&"A".repeat(40)));
        for raw in ["", "ab", "A B", "TẾT2027", "A_B_C", "ABC%", &"A".repeat(41)] {
            assert!(!good(raw), "{raw}");
        }
    }
}
