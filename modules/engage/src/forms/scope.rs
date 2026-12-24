//! Quyền theo nút tổ chức của form và bài gửi: mỗi dòng mang `org_id`, permission `engage.forms.*` là `ScopedPermission`.
//! Luật 404 / 403 / nút khoá là của `modules_common::scope`, gắn với `engage.forms.read`. Khác các phần khác: người không có quyền
//! đọc ở đâu cả cũng nhận 404 khi ĐỌC ([`read`]), không phải 403.

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::Executor;
use autoxide_kernel::error::Error;
pub(crate) use modules_common::scope::target;
use modules_common::scope::{Unit, allows};
use uuid::Uuid;

use crate::permissions::FORMS_READ;

const UNIT: Unit = Unit::read_with(&FORMS_READ);

/// Đọc dòng ở nút `org` cần `permission`: [`Unit::require_at`].
pub(crate) async fn read<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_at(principal, db, permission, org, hidden).await
}

/// Như [`read`], cho lệnh ghi, TRONG transaction: [`Unit::require_write_at`].
pub(crate) async fn write<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_write_at(principal, db, permission, org, hidden).await
}

/// Người gọi có `engage.forms.read` ở nút `org` không.
pub(crate) async fn can_read<D: Executor>(
    principal: &Principal,
    db: &D,
    org: Uuid,
) -> Result<bool, Error> {
    allows(principal, db, &FORMS_READ, org).await
}
