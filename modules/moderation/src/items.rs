//! Danh sách "cần xem lại": đọc, đánh dấu không sao, mở lại.
//!
//! **Ai thấy gì.** Cần `moderation.read` VÀ quyền đọc của chính loại bản ghi, cùng ở nút của nó. Kiểm hai lần: trên dòng của mục (câu truy
//! vấn), rồi trên nút HIỆN TẠI của bản ghi vừa nạp, vì bản ghi có thể vừa chuyển sang nút khác mà chưa kịp quét lại.
//!
//! **Tên, đoạn trích tính lại lúc đọc** từ bản ghi vừa nạp: bản ghi đã xoá, vào thùng rác hay không còn khớp thì không hiện, dù dòng mục chưa
//! kịp đóng. Nên một trang có thể ít mục hơn `limit`; hết hay chưa thì xem `next_cursor`.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Executor, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::content::{ContentKind, ContentRecord, MAX_IDS};
use autoxide_kernel::version;
use modules_common::scope::{Unit, allows};
use uuid::Uuid;

use crate::ai::scan::rows as ai_rows;
use crate::check::{tokio_yield, verdicts};
use crate::entity::{AiCheck, Item, status};
use crate::events::{ItemReviewed, ItemSnapshot};
use crate::permissions::{MODERATION_READ, MODERATION_REVIEW};
use crate::registry::{Known, Registry, is_not_enabled};
use crate::service::{Found, ModerationService, Rules, accepted, marks};

const UNIT: Unit = Unit::read_with(&MODERATION_READ);
/// Mục không có "chủ": độ sâu `own` tính như `unit`.
const NO_OWNER: Option<Col<Item, Uuid>> = None;

/// Một mục cùng bản ghi của nó như đang được lưu.
pub(crate) struct ItemView {
    pub item: Item,
    pub kind: ContentKind,
    pub record: ContentRecord,
    pub found: Found,
}

/// Chỉ lấy trạng thái này, và loại này nếu nêu.
#[derive(Debug, Clone, Default)]
pub(crate) struct Filter {
    /// `true`: những mục đã nói không sao; mặc định là mục đang chờ.
    pub dismissed: bool,
    pub kind: Option<String>,
}

fn not_found(id: Uuid) -> Error {
    Error::not_found(
        "moderation.item_not_found",
        "Nothing that needs a second look has the id `{id}`.",
    )
    .with_param("id", id)
}

/// Theo nút HIỆN TẠI của bản ghi: webhook của nút cũ không được biết gì nữa.
fn snapshot(item: &Item, status: &str) -> ItemSnapshot {
    ItemSnapshot {
        org_id: item.org_id,
        kind: item.kind.clone(),
        record_id: item.record_id,
        status: status.to_owned(),
    }
}

/// Mục mà `principal` thấy trong danh sách, theo nút ghi trên mục: danh sách và số liệu tổng quan cùng dùng, nên không lệch nhau.
pub(crate) async fn listed(
    registry: &Registry,
    tenant: &TenantContext,
    principal: &Principal,
    filter: &Filter,
) -> Result<Cond<Item>, Error> {
    let reach = principal.scope(&MODERATION_READ, Item::ORG_ID, NO_OWNER)?;
    // Mỗi loại theo phạm vi quyền đọc của chính nó; không có quyền đó (hay quyền đó đang đòi xác nhận lại) thì loại đó không hiện.
    let mut kinds = Cond::any();
    for known in registry.kinds_for(tenant).await? {
        let key = known.kind.key();
        if filter.kind.as_deref().is_some_and(|wanted| wanted != key) {
            continue;
        }
        if let Ok(readable) = principal.scope(&known.kind.read(), Item::ORG_ID, NO_OWNER) {
            let of_kind = Cond::all().with(Item::KIND.eq(key.to_owned())).with(readable);
            kinds = kinds.with(of_kind);
        }
    }
    let status = if filter.dismissed { status::DISMISSED } else { status::OPEN };
    Ok(Cond::all().with(Item::STATUS.eq(status.to_owned())).with(reach).with(kinds))
}

impl ModerationService {
    pub(crate) async fn list_items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &Filter,
        page: &PageRequest,
    ) -> Result<Page<ItemView>, Error> {
        let wanted = listed(&self.registry, tenant, principal, filter).await?;
        let read = tenant.db().read();
        let rows = read
            .find::<Item>()
            .filter(wanted)
            .page_by(Item::OPENED_AT, |item| item.opened_at, Item::ID, page)
            .await?;
        let data = self.view(tenant, principal, rows.data).await?;
        Ok(Page { data, pagination: rows.pagination })
    }

    pub(crate) async fn get_item(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ItemView, Error> {
        principal.may_attempt(&MODERATION_READ)?;
        let item = tenant.db().read_latest().find::<Item>().filter(Item::ID.eq(id)).one().await?;
        let item = item.ok_or_else(|| not_found(id))?;
        self.view(tenant, principal, vec![item]).await?.pop().ok_or_else(|| not_found(id))
    }

    /// Người xem nói không sao (`fine`), hay mở lại. `expected`: phiên bản đã đọc (`If-Match`).
    pub(crate) async fn review(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        fine: bool,
        expected: Option<Timestamp>,
    ) -> Result<ItemView, Error> {
        let seen = self.get_item(tenant, principal, id).await?;
        let transaction = tenant.db().begin_write().await?;
        let find = transaction.find::<Item>().filter(Item::ID.eq(id)).for_update();
        let before = find.one().await?.ok_or_else(|| not_found(id))?;
        let hidden = || not_found(id);
        // Bản ghi vừa chuyển nút mà chưa quét lại: phải có quyền ở cả nút ghi trên mục lẫn nút hiện tại.
        for org in [before.org_id, seen.record.org_id] {
            UNIT.require_write_at(principal, &transaction, &MODERATION_REVIEW, org, hidden).await?;
        }
        // Mục đổi từ lúc người đó đọc (hay từ lúc vừa nạp để kiểm quyền): chỗ khớp mới chưa ai xem.
        if expected.is_some_and(|expected| expected != before.updated_at)
            || before.updated_at != seen.item.updated_at
        {
            return Err(version::changed());
        }
        let found = marks(&seen.found);
        let known = before.marks()?;
        // Chữ hay từ khoá vừa đổi mà chưa kịp quét lại: người gửi phiên bản cũ chưa thấy chỗ khớp mới. Quét ngay để lần đọc sau có phiên bản mới.
        if expected.is_some() && found.iter().any(|mark| known.binary_search(mark).is_err()) {
            transaction.rollback().await?;
            if let Some(kind) = self.registry.kind(&before.kind) {
                self.check(tenant, kind, &[before.record_id]).await?;
            }
            return Err(version::changed());
        }
        let status = if fine { status::DISMISSED } else { status::OPEN };
        if before.status == status {
            transaction.rollback().await?;
            return Ok(seen);
        }
        let update = transaction
            .update::<Item>()
            .set(Item::STATUS, status.to_owned())
            .set(Item::UPDATED_AT, Timestamp::now());
        // Bỏ qua đúng những chỗ khớp người đó vừa xem (tính từ chữ hiện tại), không phải những chỗ lượt quét trước đã ghi.
        let kept = if fine { accepted(&seen.found) } else { found };
        let kept = serde_json::to_string(&kept).map_err(Error::internal)?;
        let org = seen.record.org_id;
        let update = update.set(Item::ORG_ID, org).set(Item::MARKS, kept).filter(Item::ID.eq(id));
        let item = update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
        let change = Change::updated(snapshot(&item, &before.status), snapshot(&item, status));
        let actor = Actor::from(principal);
        let subject = Some(format!("moderation.item:{id}"));
        self.outbox.record(&transaction, tenant, actor, subject, &ItemReviewed(change)).await?;
        transaction.commit().await?;
        Ok(ItemView { item, ..seen })
    }

    /// Nạp bản ghi của các mục, giữ thứ tự; bỏ thứ người gọi không xem được, không còn, hay không còn khớp.
    async fn view(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        items: Vec<Item>,
    ) -> Result<Vec<ItemView>, Error> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let rules: Rules = self.rules(tenant).await?;
        let mut wanted: HashMap<&str, Vec<Uuid>> = HashMap::new();
        for item in &items {
            wanted.entry(item.kind.as_str()).or_default().push(item.record_id);
        }
        let mut records: HashMap<Uuid, ContentRecord> = HashMap::new();
        let mut checks: HashMap<(&str, Uuid), AiCheck> = HashMap::new();
        for (key, ids) in wanted {
            // Loại của module không còn cài: không hỏi được ai, nên không hiện.
            let Some(known) = self.registry.kind(key) else { continue };
            let key = known.kind.key();
            for ids in ids.chunks(MAX_IDS) {
                match known.load(tenant, ids).await {
                    // Gói của khách tạm không có module đó: cũng không hiện.
                    Err(error) if is_not_enabled(&error) => break,
                    loaded => records.extend(loaded?),
                }
                let rows = ai_rows(tenant, key, ids).await?;
                checks.extend(rows.into_iter().map(|(id, row)| ((key, id), row)));
            }
        }
        let read = tenant.db().read_latest();
        let mut readable: HashMap<(&str, Uuid), bool> = HashMap::new();
        let mut views = Vec::with_capacity(items.len());
        for item in items {
            let (Some(known), Some(record)) =
                (self.registry.kind(&item.kind), records.remove(&item.record_id))
            else {
                continue;
            };
            let place = (known.kind.key(), record.org_id);
            let may = match readable.get(&place) {
                Some(may) => *may,
                None => {
                    let may = may_read(tenant, principal, &read, known, &record).await?;
                    readable.insert(place, may);
                    may
                }
            };
            if !may {
                continue;
            }
            // So chữ nặng CPU: nhường luồng giữa hai bản ghi.
            tokio_yield().await;
            let said = verdicts(checks.get(&(known.kind.key(), record.id)))?;
            let found = Found::of(known, &record, &rules, &said)?;
            if !found.is_empty() {
                views.push(ItemView { item, kind: known.kind, record, found });
            }
        }
        Ok(views)
    }
}

/// Người gọi thấy được bản ghi này ở nút hiện tại của nó: cả quyền xem danh sách lẫn quyền đọc của loại đó. Lỗi 401 của core (phải xác nhận lại
/// đăng nhập) được trả nguyên, để không ai tưởng là không có gì.
async fn may_read<D: Executor>(
    tenant: &TenantContext,
    principal: &Principal,
    read: &D,
    known: Known<'_>,
    record: &ContentRecord,
) -> Result<bool, Error> {
    Ok(allows(principal, read, &MODERATION_READ, record.org_id).await?
        && known.contents.may_read(tenant, principal, known.kind.key(), record).await?)
}
