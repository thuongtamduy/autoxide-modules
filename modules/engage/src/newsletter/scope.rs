//! Phạm vi tổ chức của bản tin: danh sách (và mọi thứ thuộc nó) nằm ở một nút (`org_id`); quyền `engage.newsletter.*` ở nút
//! X với tới X và nút dưới. Luật 404 / 403 / nút khoá là của `modules_common::scope`, gắn với `engage.newsletter.read`.

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Col, Cond, Executor, Queries as _, Record, TenantTx};
use autoxide_kernel::error::Error;
use modules_common::scope::Unit;
pub(crate) use modules_common::scope::{read, target};
use uuid::Uuid;

use super::entity::List;
use super::rules::list_not_found;
use crate::permissions::NEWSLETTER_READ;

const UNIT: Unit = Unit::read_with(&NEWSLETTER_READ);

/// Bộ lọc "dòng ở nút người gọi có `permission`" cho cột nút `column`.
pub(crate) fn within<R: Record>(
    principal: &Principal,
    permission: &ScopedPermission,
    column: Col<R, Uuid>,
) -> Result<Cond<R>, Error> {
    let no_owner: Option<Col<R, Uuid>> = None;
    principal.scope(permission, column, no_owner)
}

/// Ghi thứ ở nút `org`, TRONG transaction ghi: [`Unit::require_write_at`].
pub(crate) async fn write(
    transaction: &TenantTx,
    principal: &Principal,
    permission: &ScopedPermission,
    org: Uuid,
    missing: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_write_at(principal, transaction, permission, org, missing).await
}

/// Đọc thứ ở nút `org` cần `permission`, không phải quyền đọc thường (vd quyền xuất): [`Unit::require_at`].
pub(crate) async fn read_with<D: Executor>(
    db: &D,
    principal: &Principal,
    permission: &ScopedPermission,
    org: Uuid,
    missing: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_at(principal, db, permission, org, missing).await
}

/// Danh sách `id`, khoá dòng để sửa hay xoá, kèm kiểm `permission`.
pub(crate) async fn list_for_update(
    transaction: &TenantTx,
    principal: &Principal,
    permission: &ScopedPermission,
    id: Uuid,
) -> Result<List, Error> {
    let list = transaction
        .find::<List>()
        .filter(List::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| list_not_found(id))?;
    write(transaction, principal, permission, list.org_id, || list_not_found(id)).await?;
    Ok(list)
}
