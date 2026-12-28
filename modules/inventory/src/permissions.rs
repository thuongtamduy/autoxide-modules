//! Permission của module: `inventory.<việc>`, theo nút của KHO (`ScopedPermission`). Đơn vị bán hàng của một lần giữ không cho quyền gì ở kho.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const INVENTORY_READ: ScopedPermission = ScopedPermission::new(
    "inventory.read",
    "See warehouses, stock, lots, the stock ledger, goods held for orders, transfers and stock counts.",
);

pub(crate) const INVENTORY_WRITE: ScopedPermission = ScopedPermission::new(
    "inventory.write",
    "Receive and issue goods, move them between warehouses, and hold them for an order.",
);

/// Tách khỏi `inventory.write`: điều chỉnh là chỗ che được việc mất hàng.
pub(crate) const INVENTORY_ADJUST: ScopedPermission = ScopedPermission::new(
    "inventory.adjust",
    "Correct stock by hand, count it, and take goods that are held for orders.",
);

pub(crate) const INVENTORY_MANAGE: ScopedPermission = ScopedPermission::new(
    "inventory.manage",
    "Add, change and turn off warehouses, and set when a variant is low and whether it may be sold before it arrives.",
);

/// Người đếm hàng không cần quyền sửa số: họ ghi số đếm, người có `inventory.adjust` chốt.
pub(crate) const INVENTORY_COUNT: ScopedPermission = ScopedPermission::new(
    "inventory.count",
    "Start a stock count and write down what was counted. Posting it needs `inventory.adjust`.",
);

pub(crate) const INVENTORY_PURCHASE: ScopedPermission = ScopedPermission::new(
    "inventory.purchase",
    "Add and change suppliers and purchases. Taking the goods in needs `inventory.write`.",
);

/// Đổi giá vốn là đổi lãi lỗ của cửa hàng.
pub(crate) const INVENTORY_COSTS_MANAGE: ScopedPermission =
    ScopedPermission::new("inventory.costs.manage", "Set what the goods in stock cost.")
        .with_risk(Risk::Money);

/// Giá nhập là bí mật kinh doanh: người đếm hàng không cần biết.
pub(crate) const INVENTORY_COSTS_READ: ScopedPermission = ScopedPermission::new(
    "inventory.costs.read",
    "See what goods cost: on receipts, in the stock ledger, on purchases and as an average.",
)
.with_risk(Risk::SensitiveData);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        INVENTORY_READ.permission(),
        INVENTORY_WRITE.permission(),
        INVENTORY_ADJUST.permission(),
        INVENTORY_MANAGE.permission(),
        INVENTORY_COSTS_READ.permission(),
        INVENTORY_COUNT.permission(),
        INVENTORY_PURCHASE.permission(),
        INVENTORY_COSTS_MANAGE.permission(),
    ]
}
