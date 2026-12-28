//! Permission của module: `customers.<việc>`, theo phạm vi tổ chức (`ScopedPermission`): grant ở nút X với tới khách của X và nút dưới.
//! Người mua xem hồ sơ của chính mình thì không cần permission nào (`own.rs`).

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

/// Khai ở `api` vì module khác cũng hỏi quyền này.
pub(crate) const CUSTOMERS_READ: ScopedPermission = crate::api::READ;

pub(crate) const CUSTOMERS_WRITE: ScopedPermission = ScopedPermission::new(
    "customers.write",
    "Add, change and import customers and their addresses.",
);

/// Tách khỏi `customers.read`: xem từng người khác với mang cả danh sách ra ngoài.
pub(crate) const CUSTOMERS_EXPORT: ScopedPermission =
    ScopedPermission::new("customers.export", "Download customers as a CSV file (personal data).")
        .with_risk(Risk::SensitiveData);

/// Không gỡ lại được, và có thể cho một tài khoản thấy địa chỉ của hồ sơ khác.
pub(crate) const CUSTOMERS_MERGE: ScopedPermission =
    ScopedPermission::new("customers.merge", "Merge two records of the same customer into one.")
        .with_risk(Risk::Destructive);

/// Tách khỏi `customers.merge`: người mua mất đường vào hồ sơ và điểm của mình ở tài khoản đó.
pub(crate) const ACCOUNTS_DETACH: ScopedPermission = ScopedPermission::new(
    "customers.accounts.detach",
    "Detach the account from a customer record: its owner no longer sees that record or its points.",
)
.with_risk(Risk::Destructive);

pub(crate) const CUSTOMERS_DELETE: ScopedPermission = ScopedPermission::new(
    "customers.delete",
    "Delete customers for good, with all their data here.",
)
.with_risk(Risk::Destructive);

/// Tách khỏi `customers.write`: nhóm quyết giá người mua trả.
pub(crate) const GROUPS_MANAGE: ScopedPermission = ScopedPermission::new(
    "customers.groups.manage",
    "Manage customer groups and labels, and put customers in them. A group decides which price list its members buy from.",
);

/// Tách khỏi `customers.read`: ghi chú có thể nói điều tế nhị về một người.
pub(crate) const NOTES_READ: ScopedPermission =
    ScopedPermission::new("customers.notes.read", "Read the internal notes about customers.")
        .with_risk(Risk::SensitiveData);

pub(crate) const NOTES_WRITE: ScopedPermission = ScopedPermission::new(
    "customers.notes.write",
    "Write, change and delete internal notes about customers.",
);

/// Khai ở `api` vì `orders` hỏi quyền này khi nhân viên nhập đơn trả bằng điểm của khách.
pub(crate) const POINTS_REDEEM: ScopedPermission = crate::api::REDEEM;

/// Tách khỏi `customers.write`: điểm đổi được thành khoản giảm, hạng đổi được giá.
pub(crate) const LOYALTY_ADJUST: ScopedPermission = ScopedPermission::new(
    "customers.loyalty.adjust",
    "Add or take points of customers by hand, and set their tier.",
)
.with_risk(Risk::Money);

/// Chương trình là một cho cả khách thuê, nên quyền này xét ở nút gốc.
pub(crate) const LOYALTY_MANAGE: ScopedPermission = ScopedPermission::new(
    "customers.loyalty.manage",
    "Write the rules of the loyalty programme: how points are earned and used, and the tiers.",
)
.with_risk(Risk::Money);

pub(crate) fn all() -> Vec<Permission> {
    [
        CUSTOMERS_READ,
        CUSTOMERS_WRITE,
        CUSTOMERS_EXPORT,
        CUSTOMERS_MERGE,
        ACCOUNTS_DETACH,
        CUSTOMERS_DELETE,
        GROUPS_MANAGE,
        NOTES_READ,
        NOTES_WRITE,
        POINTS_REDEEM,
        LOYALTY_ADJUST,
        LOYALTY_MANAGE,
    ]
    .into_iter()
    .map(ScopedPermission::permission)
    .collect()
}
