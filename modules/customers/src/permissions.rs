//! Permission của module: `customers.<việc>`, theo phạm vi tổ chức (`ScopedPermission`): grant ở nút X với tới khách của X và nút dưới.
//! Người mua xem hồ sơ của chính mình thì không cần permission nào (`own.rs`).

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const CUSTOMERS_READ: ScopedPermission = ScopedPermission::new(
    "customers.read",
    "Read customers (personal data): name, email, phone, addresses, group and labels.",
)
.with_risk(Risk::SensitiveData);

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

pub(crate) fn all() -> Vec<Permission> {
    [
        CUSTOMERS_READ,
        CUSTOMERS_WRITE,
        CUSTOMERS_EXPORT,
        CUSTOMERS_MERGE,
        CUSTOMERS_DELETE,
        GROUPS_MANAGE,
        NOTES_READ,
        NOTES_WRITE,
    ]
    .into_iter()
    .map(ScopedPermission::permission)
    .collect()
}
