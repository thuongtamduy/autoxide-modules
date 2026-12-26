//! Permission của module: `orders.<việc>`, theo nút BÁN của đơn (`ScopedPermission`). Người mua xem, huỷ đơn của chính mình thì không cần permission nào
//! (`own.rs`, `guest.rs`).

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const ORDERS_READ: ScopedPermission = ScopedPermission::new(
    "orders.read",
    "See orders with their buyers (personal data), payments, returns and history.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const ORDERS_WRITE: ScopedPermission = ScopedPermission::new(
    "orders.write",
    "Enter orders for buyers, confirm them, prepare them and correct who receives them.",
);

/// Tách khỏi `orders.write`: người giao hàng không cần quyền sửa đơn.
pub(crate) const ORDERS_FULFIL: ScopedPermission = ScopedPermission::new(
    "orders.fulfil",
    "Hand orders over to the carrier (goods leave the warehouse), and record that they were delivered or came back undelivered.",
);

/// Tách khỏi `orders.fulfil`: ngày giao quyết mức thuế và kỳ kê khai, nên lùi xa không phải việc của mọi người giao hàng.
pub(crate) const ORDERS_BACKDATE: ScopedPermission = crate::api::BACKDATE;

pub(crate) const ORDERS_CANCEL: ScopedPermission =
    ScopedPermission::new("orders.cancel", "Cancel orders for the shop.")
        .with_risk(Risk::Destructive);

/// Đổi số tiền người mua trả: tách riêng để không phải ai nhập đơn cũng giảm giá được.
pub(crate) const ORDERS_DISCOUNT: ScopedPermission = ScopedPermission::new(
    "orders.discount",
    "Give a discount by hand and set the delivery fee of an order by hand.",
)
.with_risk(Risk::Money);

pub(crate) const ORDERS_PAYMENTS_WRITE: ScopedPermission = ScopedPermission::new(
    "orders.payments.write",
    "Record that money for an order arrived (cash on delivery, bank transfer).",
)
.with_risk(Risk::Money);

/// Tách khỏi `orders.payments.write`: người ghi tiền không tự xoá dấu tiền mình đã ghi.
pub(crate) const ORDERS_PAYMENTS_REVERSE: ScopedPermission = ScopedPermission::new(
    "orders.payments.reverse",
    "Reverse a payment or refund that was recorded by hand by mistake; the wrong entry stays visible.",
)
.with_risk(Risk::Money);

/// Tách khỏi việc ghi tiền vào: một người vừa ghi thu vừa ghi hoàn thì không ai kiểm được.
pub(crate) const ORDERS_REFUND: ScopedPermission =
    ScopedPermission::new("orders.refund", "Give money of an order back to its buyer.")
        .with_risk(Risk::Money);

pub(crate) const ORDERS_RETURNS_MANAGE: ScopedPermission = ScopedPermission::new(
    "orders.returns.manage",
    "Approve and refuse returns, and record the goods that came back.",
);

/// Tách khỏi `orders.read`: xem từng đơn khác với mang cả danh sách người mua ra ngoài.
pub(crate) const ORDERS_EXPORT: ScopedPermission = ScopedPermission::new(
    "orders.export",
    "Download orders and their lines as CSV files (personal data).",
)
.with_risk(Risk::SensitiveData);

pub(crate) const ORDERS_MANAGE: ScopedPermission = ScopedPermission::new(
    "orders.manage",
    "Set how a shop sells: payment methods, delivery fees, how tax is rounded, how long buyers may pay and return.",
);

pub(crate) fn all() -> Vec<Permission> {
    [
        ORDERS_READ,
        ORDERS_WRITE,
        ORDERS_FULFIL,
        ORDERS_BACKDATE,
        ORDERS_CANCEL,
        ORDERS_DISCOUNT,
        ORDERS_PAYMENTS_WRITE,
        ORDERS_PAYMENTS_REVERSE,
        ORDERS_REFUND,
        ORDERS_RETURNS_MANAGE,
        ORDERS_EXPORT,
        ORDERS_MANAGE,
    ]
    .into_iter()
    .map(ScopedPermission::permission)
    .collect()
}
