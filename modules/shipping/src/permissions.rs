//! Permission của module: `shipping.<việc>`, theo nút của dòng dữ liệu (nút BÁN của đơn với kiện hàng). Người mua xem hành trình đơn của mình thì không cần permission nào.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const SHIPPING_READ: ScopedPermission = ScopedPermission::new(
    "shipping.read",
    "See ways to deliver, fees and parcels: where they are, tracking codes, cash to collect. No names or addresses of buyers.",
);

pub(crate) const SHIPPING_WRITE: ScopedPermission = ScopedPermission::new(
    "shipping.write",
    "Create, book and cancel parcels, and record where they are. The order follows: goods leave the warehouse, a delivery makes its tax final, a parcel that comes back closes the order.",
);

/// Tách khỏi `shipping.write`: nhãn là chỗ duy nhất của module có tên và địa chỉ người mua.
pub(crate) const SHIPPING_LABELS: ScopedPermission = ScopedPermission::new(
    "shipping.labels.read",
    "Print the labels of parcels, with the name, phone number and address of the buyer.",
)
.with_risk(Risk::SensitiveData);

/// Tách khỏi `shipping.write`: số tiền ghi ở đây thành tiền đã trả của đơn.
pub(crate) const SHIPPING_CASH: ScopedPermission = ScopedPermission::new(
    "shipping.cash.write",
    "Record cash collected on delivery, which counts as a payment of the order, and close differences with the carrier.",
)
.with_risk(Risk::Money);

pub(crate) const SHIPPING_MANAGE: ScopedPermission = ScopedPermission::new(
    "shipping.manage",
    "Set ways to deliver, delivery zones, fees and the address goods are sent from.",
);

pub(crate) fn all() -> Vec<Permission> {
    [SHIPPING_READ, SHIPPING_WRITE, SHIPPING_LABELS, SHIPPING_CASH, SHIPPING_MANAGE]
        .into_iter()
        .map(ScopedPermission::permission)
        .collect()
}
