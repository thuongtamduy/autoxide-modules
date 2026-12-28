//! Service của module: MỌI luật nằm ở các khối `impl` của [`InventoryService`], mỗi file một việc. REST, tool MCP, file nhập và trait cho module
//! khác gọi chung.
//!
//! Thứ tự khoá trong mọi transaction ghi, để hai lệnh không chờ nhau vòng tròn: chứng từ (lần giữ, phiếu chuyển, phiếu kiểm) → kho (khoá chia
//! sẻ) → dòng tồn theo ID (`book.rs`) → phần còn lại.

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Col, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use catalog::api::Catalog;
use modules_common::scope;
use uuid::Uuid;

use crate::entity::Warehouse;
use crate::errors::warehouse_not_found;
use crate::permissions::{INVENTORY_COSTS_READ, INVENTORY_READ};

/// Ngoài phạm vi đọc thì 404, đọc được mà không làm được thì 403.
pub(crate) const UNIT: scope::Unit = scope::Unit::read_with(&INVENTORY_READ);

pub(crate) struct InventoryService {
    pub(crate) catalog: Arc<dyn Catalog>,
    pub(crate) outbox: Outbox,
    pub(crate) jobs: JobQueue,
}

/// Giữ khoá chia sẻ các kho `ids`, theo thứ tự ID. Lệnh cần nhiều kho gọi hàm này TRƯỚC khi kiểm quyền: kiểm quyền để ghi khoá cả các nút của cây, và
/// thứ tự khoá chung của module là chứng từ → kho → cây → dòng tồn. Đi ngược thì chờ vòng tròn với người đang sửa kho hay sửa cây.
pub(crate) async fn share_houses(
    transaction: &TenantTx,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<Vec<Warehouse>, Error> {
    let find = transaction.find::<Warehouse>().filter(Warehouse::ID.is_in(ids));
    find.order_asc(Warehouse::ID).for_share().all().await
}

/// Kho `id` để ghi trong transaction: giữ khoá chia sẻ (không ai xoá hay đổi nó giữa chừng) và kiểm quyền ở nút của nó.
pub(crate) async fn house_for(
    transaction: &TenantTx,
    principal: &Principal,
    permission: &ScopedPermission,
    id: Uuid,
) -> Result<Warehouse, Error> {
    let find = transaction.find::<Warehouse>().filter(Warehouse::ID.eq(id));
    let house = find.for_share().one().await?.ok_or_else(|| warehouse_not_found(id))?;
    let hidden = || warehouse_not_found(id);
    UNIT.require_write_at(principal, transaction, permission, house.org_id, hidden).await?;
    Ok(house)
}

/// Phiên bản bên gọi đã đọc phải còn là bản hiện tại; `None` (`*`): bản nào cũng được.
pub(crate) fn unchanged(expected: Option<Timestamp>, current: Timestamp) -> Result<(), Error> {
    match expected {
        Some(expected) if expected != current => Err(version::changed()),
        _ => Ok(()),
    }
}

/// Phiên bản kế tiếp của một dòng: luôn lớn hơn bản trước, kể cả khi đồng hồ đứng yên hay lùi.
pub(crate) fn next_version(before: Timestamp) -> Timestamp {
    let now = Timestamp::now();
    if now > before { now } else { before + autoxide_kernel::time::Duration::from_micros(1) }
}

/// Một bản ghi của lượt chạy theo lô bị lỗi: ghi log và số đo rồi lượt đi tiếp, để một bản ghi hỏng không chặn mọi bản ghi sau nó.
pub(crate) fn skipped(work: &'static str, id: Uuid, error: &Error) {
    metrics::counter!("inventory_records_skipped_total", "work" => work).increment(1);
    tracing::error!(work, %id, code = error.code(), %error, "a record was skipped; the rest of the run goes on");
}

impl InventoryService {
    /// Nút của kho `id`, sau khi kiểm sớm `permission` ở đó: cho việc phải làm trước transaction (hỏi `catalog`). Lệnh ghi kiểm lại bằng
    /// [`house_for`]; nút của kho không bao giờ đổi.
    pub(crate) async fn unit_of_house(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &ScopedPermission,
        id: Uuid,
    ) -> Result<Uuid, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Warehouse>().filter(Warehouse::ID.eq(id));
        let house = find.one().await?.ok_or_else(|| warehouse_not_found(id))?;
        let hidden = || warehouse_not_found(id);
        UNIT.require_at(principal, &read, permission, house.org_id, hidden).await?;
        Ok(house.org_id)
    }

    /// Những nút trong `units` mà người gọi được xem giá vốn: phần giá của các nút khác phải bỏ khỏi câu trả lời.
    pub(crate) async fn units_with_costs(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        units: impl IntoIterator<Item = Uuid>,
    ) -> Result<HashSet<Uuid>, Error> {
        let units: HashSet<Uuid> = units.into_iter().collect();
        if units.is_empty() {
            return Ok(units);
        }
        // Hỏi qua bảng kho: một câu, dù bao nhiêu nút. Nút nào ở đây cũng là nút của một kho.
        let no_owner: Option<Col<Warehouse, Uuid>> = None;
        let allowed = match principal.scope(&INVENTORY_COSTS_READ, Warehouse::ORG_ID, no_owner) {
            Ok(allowed) => allowed,
            Err(error) if scope::is_scope_error(&error) => return Ok(HashSet::new()),
            Err(error) => return Err(error),
        };
        let read = tenant.db().read_latest();
        let find = read.find::<Warehouse>().filter(allowed);
        let find = find.filter(Warehouse::ORG_ID.is_in(units)).select((Warehouse::ORG_ID,));
        let rows = find.group_by(Warehouse::ORG_ID).all().await?;
        Ok(rows.into_iter().map(|(unit,)| unit).collect())
    }

    /// Kho `id` để đọc.
    pub(crate) async fn house_to_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Warehouse, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Warehouse>().filter(Warehouse::ID.eq(id));
        let house = find.one().await?.ok_or_else(|| warehouse_not_found(id))?;
        let hidden = || warehouse_not_found(id);
        scope::read(principal, &read, &INVENTORY_READ, house.org_id, hidden).await?;
        Ok(house)
    }
}
