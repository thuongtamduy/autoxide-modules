//! Phạm vi tổ chức: danh mục, thương hiệu, sản phẩm thuộc một nút của cây tổ chức (`org_id`, website của nút đó); dữ liệu của
//! cả khách mang nút gốc (`= tenant_id`). Luật 404 / 403 / nút khoá là của `modules_common::scope`, chung với các module khác;
//! ở đây gắn nó với `catalog.read`.

use std::collections::BTreeSet;

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::Executor;
use autoxide_kernel::error::Error;
use modules_common::scope::{Unit, allows};
pub(crate) use modules_common::scope::{chain, is_scope_error, target};
use uuid::Uuid;

use crate::permissions::CATALOG_READ;

const UNIT: Unit = Unit::read_with(&CATALOG_READ);

/// Đọc một dòng của nút `org`; ngoài phạm vi `catalog.read` thì lỗi `hidden` (404 của loại dòng đó).
pub(crate) async fn read<D: Executor>(
    principal: &Principal,
    db: &D,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    modules_common::scope::read(principal, db, &CATALOG_READ, org, hidden).await
}

/// Ghi một dòng, TRONG transaction ghi: [`Unit::require_write_at`].
pub(crate) async fn write<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_write_at(principal, db, permission, org, hidden).await
}

/// Kiểm sớm trước transaction (trước khi gọi module khác): [`Unit::require_at`].
pub(crate) async fn early<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_at(principal, db, permission, org, hidden).await
}

/// Ẩn hàng vi phạm đúng hạn, cả khi nút đang khoá: [`Unit::duty`].
pub(crate) async fn duty<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.duty(principal, db, permission, org, hidden).await
}

/// Lỗi quyền trên một dòng: không đọc được dòng thì thành `hidden` (404): [`Unit::conceal`].
pub(crate) async fn conceal<D: Executor>(
    principal: &Principal,
    db: &D,
    org: Uuid,
    error: Error,
    hidden: impl FnOnce() -> Error,
) -> Result<Error, Error> {
    UNIT.conceal(principal, db, org, error, hidden).await
}

/// Trong các hàng `(nút, đã từng mở bán)`: những nút mà hàng NHÁP ở đó người gọi, đang sửa một thứ ở nút `own`, không đọc được. Hàng nháp ấy
/// phải được báo như không có. Nút `own` thì bên gọi đã kiểm quyền rồi.
pub(crate) async fn unread_drafts<D: Executor>(
    db: &D,
    principal: &Principal,
    own: Uuid,
    rows: impl Iterator<Item = (Uuid, bool)>,
) -> Result<BTreeSet<Uuid>, Error> {
    let drafts = rows.filter(|(org, sold)| !sold && *org != own);
    let mut unread = BTreeSet::new();
    for org in drafts.map(|(org, _)| org).collect::<BTreeSet<Uuid>>() {
        if !allows(principal, db, &CATALOG_READ, org).await? {
            unread.insert(org);
        }
    }
    Ok(unread)
}
