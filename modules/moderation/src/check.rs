//! Quét: nạp bản ghi, so từ khoá, thêm những gì AI đã báo mà vẫn còn đúng, ghi lại mục cần xem. Không gọi AI: chỉ hẹn nó xem thứ mới
//! (`ai/scan.rs`), nên kết quả của từ khoá không bao giờ phải chờ.
//!
//! Chạy sau khi lưu (event) hay trong lượt quét lại, không bao giờ trong transaction của bên lưu. Phần lớn bản ghi không khớp gì và chưa có
//! mục: khi đó chỉ đọc, không ghi, nên quét không tranh chỗ ghi với việc bán hàng (SQLite chỉ có một bên ghi).
//!
//! **Hai lượt quét cùng một bản ghi:** không giữ khoá trong lúc đọc. Bên nào GHI thì ghi xong đọc lại bản ghi và số phiên bản từ khoá; khác lúc
//! tính thì làm lại. Bên ghi cuối cùng luôn tự kiểm, nên kết quả cuối luôn theo chữ và từ khoá mới nhất.

use std::collections::HashMap;

use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::content::MAX_IDS;
use uuid::Uuid;

use crate::ai::prompt::Verdict;
use crate::ai::scan::{row_id, rows as ai_rows};
use crate::entity::{AiCheck, Item, status};
use crate::registry::{Known, is_not_enabled};
use crate::rescan::Reason;
use crate::service::{Found, ModerationService, marks};
use crate::{ids, notice, rescan};

/// Số lần làm lại khi bản ghi đổi liên tục; hết thì báo lỗi để event / job được giao lại sau.
const TRIES: usize = 5;

/// Ai gọi một lượt xét.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum From {
    /// Bản ghi vừa lưu, từ khoá vừa đổi, hay lượt quét lại.
    Save,
    /// AI vừa xem xong bản ghi đó.
    Ai,
}

/// Việc phải làm với mục của một bản ghi.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// Chưa có mục: mở mục.
    Open,
    /// Mục đang mở mà chỗ khớp hay nút đổi.
    Update(Item),
    /// Đã nói không sao, nhưng nay có chỗ khớp chưa ai xem.
    Reopen(Item),
    /// Đã nói không sao, chỉ nút đổi.
    Move(Item),
    /// Hết chỗ khớp, hay bản ghi không còn.
    Close(Item),
}

/// `marks`: chỗ khớp hiện nay của bản ghi, đã sắp; `org`: nút của nó, `None` khi bản ghi không còn (hay đang trong thùng rác).
fn decide(
    existing: Option<&Item>,
    org: Option<Uuid>,
    marks: &[String],
) -> Result<Option<Step>, Error> {
    let Some(item) = existing else {
        return Ok((org.is_some() && !marks.is_empty()).then_some(Step::Open));
    };
    let seen = item.marks()?;
    let moved = org.is_some_and(|org| org != item.org_id);
    if item.status == status::DISMISSED {
        // Giữ lại cả khi nay không khớp gì: chữ quay về đúng như lúc đã xem, hay từ khoá tắt rồi bật lại, thì không báo nữa.
        let new = marks.iter().any(|mark| seen.binary_search(mark).is_err());
        return Ok(match (new, moved) {
            (true, _) => Some(Step::Reopen(item.clone())),
            (false, true) => Some(Step::Move(item.clone())),
            (false, false) => None,
        });
    }
    if marks.is_empty() {
        return Ok(Some(Step::Close(item.clone())));
    }
    Ok((moved || seen != marks).then(|| Step::Update(item.clone())))
}

impl Item {
    pub(crate) fn marks(&self) -> Result<Vec<String>, Error> {
        serde_json::from_str(&self.marks).map_err(Error::internal)
    }
}

impl ModerationService {
    /// Quét các bản ghi `ids` của một loại; gọi lại bao nhiêu lần cũng cho cùng kết quả.
    pub(crate) async fn check(
        &self,
        tenant: &TenantContext,
        known: Known<'_>,
        ids: &[Uuid],
    ) -> Result<(), Error> {
        self.check_from(tenant, known, ids, From::Save).await
    }

    /// Như [`check`](Self::check), `from`: ai gọi.
    pub(crate) async fn check_from(
        &self,
        tenant: &TenantContext,
        known: Known<'_>,
        ids: &[Uuid],
        from: From,
    ) -> Result<(), Error> {
        for ids in ids.chunks(MAX_IDS) {
            let mut left = ids.to_vec();
            for time in 0..TRIES {
                left = self.pass(tenant, known, &left, (time == 0).then_some(from)).await?;
                if left.is_empty() {
                    break;
                }
            }
            if !left.is_empty() {
                return Err(Error::internal(format!(
                    "{} records of `{}` keep changing while they are checked",
                    left.len(),
                    known.kind.key()
                )));
            }
        }
        Ok(())
    }

    /// Một lượt; trả những bản ghi phải làm lại vì có gì đó đổi trong lúc quét.
    async fn pass(
        &self,
        tenant: &TenantContext,
        known: Known<'_>,
        ids: &[Uuid],
        first: Option<From>,
    ) -> Result<Vec<Uuid>, Error> {
        let rules = self.rules(tenant).await?;
        let key = known.kind.key();
        // Kết luận của AI đọc TRƯỚC bản ghi, và so lại sau khi ghi, như từ khoá.
        let seen = ai_rows(tenant, key, ids).await?;
        let records = known.load(tenant, ids).await?;
        if let Some(from) = first {
            self.follow_moves(tenant, &records, &seen).await?;
            self.queue_for_ai(tenant, known, &records, &seen, from).await?;
        }
        let read = tenant.db().read_latest();
        let items = read
            .find::<Item>()
            .filter(Item::KIND.eq(key.to_owned()))
            .filter(Item::RECORD_ID.is_in(ids.iter().copied()))
            .all()
            .await?;
        let items: HashMap<Uuid, Item> =
            items.into_iter().map(|item| (item.record_id, item)).collect();
        let mut steps = Vec::new();
        for id in ids {
            let record = records.get(id);
            let marks = match record {
                Some(record) => marks(&Found::of(known, record, &rules, &verdicts(seen.get(id))?)?),
                None => Vec::new(),
            };
            let org = record.map(|record| record.org_id);
            if let Some(step) = decide(items.get(id), org, &marks)? {
                steps.push((*id, org, marks, step));
            }
            // So chữ là việc nặng CPU trong hàm `async`: nhường chỗ giữa hai bản ghi để không giữ luồng của việc khác.
            tokio_yield().await;
        }
        if steps.is_empty() {
            return Ok(Vec::new());
        }
        let mut again = Vec::new();
        let mut opened = false;
        let transaction = tenant.db().begin_write().await?;
        for (id, org, marks, step) in &steps {
            opened |= matches!(step, Step::Open | Step::Reopen(_));
            if !write(&transaction, tenant, key, *id, *org, marks, step).await? {
                again.push(*id);
            }
        }
        if opened {
            notice::plan(&self.jobs, &transaction, tenant).await?;
        }
        transaction.commit().await?;
        // Tự kiểm: chữ, từ khoá hay kết luận của AI đã đổi kể từ lúc đọc?
        let written: Vec<Uuid> = steps.iter().map(|(id, ..)| *id).collect();
        if self.revision(tenant).await? != rules.revision {
            return Ok(written);
        }
        let looked = ai_rows(tenant, key, &written).await?;
        let now = known.load(tenant, &written).await?;
        let said =
            |rows: &HashMap<Uuid, AiCheck>, id: &Uuid| rows.get(id).map(|row| row.verdicts.clone());
        let same =
            |id: &Uuid| now.get(id) == records.get(id) && said(&looked, id) == said(&seen, id);
        let changed = |id: &&Uuid| !same(id) && !again.contains(*id);
        let changed: Vec<Uuid> = written.iter().filter(changed).copied().collect();
        again.extend(changed);
        Ok(again)
    }
}

/// Kết luận của AI trong dòng `row`; không có dòng thì chưa có kết luận nào.
pub(crate) fn verdicts(row: Option<&AiCheck>) -> Result<Vec<Verdict>, Error> {
    row.map_or(Ok(Vec::new()), AiCheck::verdicts)
}

/// `false`: dòng đã bị một lượt khác đổi trước, phải làm lại.
async fn write(
    transaction: &TenantTx,
    tenant: &TenantContext,
    kind: &str,
    id: Uuid,
    org: Option<Uuid>,
    marks: &[String],
    step: &Step,
) -> Result<bool, Error> {
    let now = Timestamp::now();
    let of = |item: &Item| {
        Cond::all().with(Item::ID.eq(item.id)).with(Item::UPDATED_AT.eq(item.updated_at))
    };
    if let Step::Close(item) = step {
        return Ok(transaction.delete::<Item>().filter(of(item)).exec().await? == 1);
    }
    // Mọi việc còn lại chỉ có khi bản ghi còn.
    let Some(org) = org else { return Ok(true) };
    let changed = |item| {
        let update = transaction.update::<Item>().filter(of(item)).set(Item::ORG_ID, org);
        Ok::<_, Error>(update.set(Item::MARKS, json(marks)?).set(Item::UPDATED_AT, now))
    };
    let written = match step {
        Step::Close(_) => return Ok(true),
        Step::Move(item) => {
            let update = transaction.update::<Item>().set(Item::ORG_ID, org);
            update.filter(of(item)).exec().await?
        }
        Step::Update(item) => changed(item)?.exec().await?,
        Step::Reopen(item) => {
            let update = changed(item)?.set(Item::STATUS, status::OPEN.to_owned());
            update.set(Item::OPENED_AT, now).exec().await?
        }
        Step::Open => {
            let item = Item {
                id: ids::of("moderation_item", &format!("{kind}:{id}")),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: org,
                kind: kind.to_owned(),
                record_id: id,
                status: status::OPEN.to_owned(),
                marks: json(marks)?,
                opened_at: now,
                updated_at: now,
            };
            // Lượt khác vừa mở cùng mục: không lỗi, làm lại để so với mục đó.
            let target = [Item::TENANT_ID.key(), Item::ID.key()];
            transaction.insert(item).on_conflict_do_nothing(target).exec().await?
        }
    };
    Ok(written == 1)
}

fn json(marks: &[String]) -> Result<String, Error> {
    serde_json::to_string(marks).map_err(Error::internal)
}

/// Trả lượt cho việc khác một lần (như `tokio::task::yield_now`, không cần thêm `tokio` vào module).
pub(crate) async fn tokio_yield() {
    let mut yielded = false;
    std::future::poll_fn(move |context| {
        if std::mem::replace(&mut yielded, true) {
            return std::task::Poll::Ready(());
        }
        context.waker().wake_by_ref();
        std::task::Poll::Pending
    })
    .await;
}

/// Nghe event của mọi nguồn: bản ghi đổi thì quét lại, xoá hẳn thì bỏ mục của nó.
pub(crate) struct Listener(pub std::sync::Arc<ModerationService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Listener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Subject `<loại>:<id>`. Event của thứ khác (hay không nêu gì) thì không phải việc ở đây.
        let subject = event.subject.as_deref().and_then(|subject| subject.split_once(':'));
        let Some((key, id)) = subject else { return Ok(()) };
        let (Some(known), Ok(id)) = (self.0.registry.kind(key), Uuid::try_parse(id)) else {
            return Ok(());
        };
        let tenant = &event.tenant;
        if known.kind.removed().contains(&event.name.as_str()) {
            let transaction = tenant.db().begin_write().await?;
            let delete = transaction.delete::<Item>().filter(Item::KIND.eq(key.to_owned()));
            delete.filter(Item::RECORD_ID.eq(id)).exec().await?;
            let row = AiCheck::ID.eq(row_id(key, id));
            transaction.delete::<AiCheck>().filter(row).exec().await?;
            return transaction.commit().await;
        }
        // Lần đầu có việc ở khách này, hay vừa lên bộ từ khoá mới: quét cả dữ liệu đã có, trong nền.
        self.0.catch_up(tenant, Reason::Defaults).await?;
        match self.0.check(tenant, known, &[id]).await {
            // Gói của khách vừa bỏ module đó: không đọc được nữa, giao lại event bao nhiêu lần cũng vậy.
            Err(error) if is_not_enabled(&error) => Ok(()),
            done => done,
        }
    }
}

/// Dữ liệu vừa sang từ khách khác (tách, gộp): mục và từ khoá đã đi cùng, quét lại để khớp với từ khoá ở đây.
pub(crate) struct AfterMove(pub std::sync::Arc<ModerationService>);

#[autoxide_kernel::async_trait]
impl EventHandler for AfterMove {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let transaction = event.tenant.db().begin_write().await?;
        rescan::start(&self.0, &transaction, &event.tenant, Reason::Moved).await?;
        crate::notice::renew(&self.0.jobs, &transaction, &event.tenant).await?;
        transaction.commit().await
    }
}

/// Core chạy việc này sau khi module lỡ event (bị tắt, gói của khách không có nó): quét lại dữ liệu đã có. Mục của bản ghi đã xoá trong lúc đó cũng
/// được bỏ (`rescan.rs`, `close_gone`).
pub(crate) const RECONCILE: &str = "moderation.reconcile";

pub(crate) struct Reconcile(pub std::sync::Arc<ModerationService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Reconcile {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref();
        let tenant = tenant.ok_or_else(|| Error::internal("a missed check needs its tenant"))?;
        let transaction = tenant.db().begin_write().await?;
        rescan::start(&self.0, &transaction, tenant, Reason::Missed).await?;
        crate::notice::renew(&self.0.jobs, &transaction, tenant).await?;
        transaction.commit().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(status: &str, org: Uuid, marks: &[&str]) -> Item {
        Item {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(org)),
            org_id: org,
            kind: "shop.item".to_owned(),
            record_id: Uuid::now_v7(),
            status: status.to_owned(),
            marks: serde_json::to_string(marks).unwrap(),
            opened_at: Timestamp::now(),
            updated_at: Timestamp::now(),
        }
    }

    fn step(existing: Option<&Item>, org: Option<Uuid>, marks: &[&str]) -> &'static str {
        let marks: Vec<String> = marks.iter().map(|mark| (*mark).to_owned()).collect();
        match decide(existing, org, &marks).unwrap() {
            None => "none",
            Some(Step::Open) => "open",
            Some(Step::Update(_)) => "update",
            Some(Step::Reopen(_)) => "reopen",
            Some(Step::Move(_)) => "move",
            Some(Step::Close(_)) => "close",
        }
    }

    #[test]
    fn bang_quyet_dinh() {
        let (here, there) = (Uuid::now_v7(), Uuid::now_v7());
        assert_eq!(step(None, Some(here), &["a"]), "open");
        assert_eq!(step(None, Some(here), &[]), "none");
        assert_eq!(step(None, None, &[]), "none");
        let open = item(status::OPEN, here, &["a", "b"]);
        assert_eq!(step(Some(&open), Some(here), &["a", "b"]), "none");
        assert_eq!(step(Some(&open), Some(here), &["a"]), "update");
        assert_eq!(step(Some(&open), Some(there), &["a", "b"]), "update");
        assert_eq!(step(Some(&open), Some(here), &[]), "close");
        assert_eq!(step(Some(&open), None, &[]), "close");
        let fine = item(status::DISMISSED, here, &["a", "b"]);
        // Bớt chỗ khớp, hết chỗ khớp, vào thùng rác: vẫn là thứ đã xem.
        for (org, marks) in [(Some(here), &["a"][..]), (Some(here), &[]), (None, &[])] {
            assert_eq!(step(Some(&fine), org, marks), "none");
        }
        // Chữ đổi hay từ khoá mới: có một dấu chưa từng thấy.
        assert_eq!(step(Some(&fine), Some(here), &["a", "c"]), "reopen");
        assert_eq!(step(Some(&fine), Some(there), &["a"]), "move");
    }
}
