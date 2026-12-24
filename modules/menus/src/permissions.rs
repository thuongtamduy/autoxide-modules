//! Permission của module: `menus.<việc>`, theo phạm vi tổ chức (`ScopedPermission`, M9): grant ở nút X với tới menu
//! của X và nút dưới. Handler REST chốt sớm `principal.may_attempt(&…)`, service kiểm nút của menu; tool MCP khai
//! `.requires(…)`. Kiểm bằng permission, không bằng tên role. Endpoint công khai (đọc menu cho website) không cần
//! permission.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const MENUS_READ: ScopedPermission =
    ScopedPermission::new("menus.read", "Read menus and their items as they are saved.");

pub(crate) const MENUS_WRITE: ScopedPermission =
    ScopedPermission::new("menus.write", "Create and change menus and their items.");

pub(crate) const MENUS_DELETE: ScopedPermission =
    ScopedPermission::new("menus.delete", "Delete menus for good.").with_risk(Risk::Destructive);

pub(crate) fn all() -> Vec<Permission> {
    vec![MENUS_READ.permission(), MENUS_WRITE.permission(), MENUS_DELETE.permission()]
}
