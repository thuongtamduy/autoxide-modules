//! Phạm vi tổ chức của menu (M9): mỗi menu thuộc một nút của cây tổ chức (`org_id`, website của nút đó); menu của cả
//! khách mang nút gốc (`= tenant_id`). Permission `menus.*` là `ScopedPermission`: grant ở nút X với tới menu của X và
//! nút dưới. Luật 404 / 403 / nút khoá là của `modules_common::scope`; ở đây gắn nó với `menus.read` và lỗi 404 của menu.
//!
//! - đọc một menu: [`read`] (ngoài phạm vi → 404, không lộ menu tồn tại);
//! - ghi một menu: [`writable`] (đọc menu trong transaction rồi `require_write_at`: nút đang khoá → `org_frozen`;
//!   ngoài phạm vi đọc → 404, đọc được mà không ghi được → 403);
//! - danh sách: `principal.scope(&MENUS_READ, Menu::ORG_ID, None)` ở service.

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Executor, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use modules_common::scope::{self, Unit};
pub(crate) use modules_common::scope::{chain, root, target};
use uuid::Uuid;

use crate::entity::Menu;
use crate::permissions::MENUS_READ;
use crate::rules::menu_not_found;

const UNIT: Unit = Unit::read_with(&MENUS_READ);

/// Đọc menu ở nút `org` cần `permission`; ngoài phạm vi: 404 `menus.menu_not_found`.
pub(crate) async fn read<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    menu: &Menu,
) -> Result<(), Error> {
    scope::read(principal, db, permission, menu.org_id, || menu_not_found(menu.id)).await
}

/// Kiểm sớm `permission` (ghi) trên `menu` trước transaction (trước khi hỏi `content` về đích của mục); lệnh ghi kiểm
/// lại bằng [`writable`]. Cùng cách báo như [`writable`]: ngoài phạm vi đọc → 404, đọc được mà không ghi được → 403.
pub(crate) async fn early<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    menu: &Menu,
) -> Result<(), Error> {
    UNIT.require_at(principal, db, permission, menu.org_id, || menu_not_found(menu.id)).await
}

/// Menu `id` đọc TRONG transaction ghi, kèm kiểm `permission` theo luật ghi của kernel. Không có, hay ngoài phạm vi đọc
/// (`menus.read`): 404; đọc được mà không ghi được: 403. Gọi trước khi khoá / kiểm phiên bản, để người không đủ quyền
/// không biết menu có vừa đổi hay không.
pub(crate) async fn writable(
    transaction: &TenantTx,
    principal: &Principal,
    permission: &ScopedPermission,
    id: Uuid,
) -> Result<Menu, Error> {
    let menu = transaction
        .find::<Menu>()
        .filter(Menu::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| menu_not_found(id))?;
    let hidden = || menu_not_found(id);
    UNIT.require_write_at(principal, transaction, permission, menu.org_id, hidden).await?;
    Ok(menu)
}
