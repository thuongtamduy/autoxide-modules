//! Phạm vi tổ chức: mỗi khách, nhóm, nhãn thuộc một nút của cây tổ chức (`org_id`). Luật 404 / 403 / nút khoá là của `modules_common::scope`, chung
//! với các module khác; ở đây gắn nó với `customers.read`.

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Col, Cond, Executor, Record};
use autoxide_kernel::error::Error;
use modules_common::scope::Unit;
pub(crate) use modules_common::scope::{chain, target};
use uuid::Uuid;

use crate::permissions::CUSTOMERS_READ;

const UNIT: Unit = Unit::read_with(&CUSTOMERS_READ);

/// Bộ lọc "dòng ở nút người gọi có `permission`" cho cột nút `column`.
pub(crate) fn within<R: Record>(
    principal: &Principal,
    permission: &ScopedPermission,
    column: Col<R, Uuid>,
) -> Result<Cond<R>, Error> {
    let no_owner: Option<Col<R, Uuid>> = None;
    principal.scope(permission, column, no_owner)
}

/// Đọc một dòng của nút `org` cần `permission`; ngoài phạm vi thì `hidden` (404).
pub(crate) async fn read<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_at(principal, db, permission, org, hidden).await
}

/// Ghi một dòng của nút `org`, TRONG transaction ghi: [`Unit::require_write_at`].
pub(crate) async fn write<D: Executor>(
    principal: &Principal,
    transaction: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_write_at(principal, transaction, permission, org, hidden).await
}
