//! Lỗi dùng ở nhiều chỗ của module. Mã nào cũng có bản dịch ở `locales/vi.json` và một mục ở `ERRORS.md`.

use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;

use crate::entity::Order;

/// Cũng là câu trả lời cho đơn ngoài phạm vi, đơn của người khác, đơn còn đang đặt.
pub(crate) fn order_not_found() -> Error {
    Error::not_found("orders.order_not_found", "There is no such order.")
}

pub(crate) fn payment_not_found() -> Error {
    Error::not_found("orders.payment_not_found", "There is no such payment of this order.")
}

pub(crate) fn return_not_found() -> Error {
    Error::not_found("orders.return_not_found", "There is no such return.")
}

pub(crate) fn site_not_found() -> Error {
    Error::not_found("orders.site_not_found", "There is no such website.")
}

/// Việc này không làm được khi đơn đang ở trạng thái đó.
pub(crate) fn wrong_status(order: &Order) -> Error {
    Error::conflict("orders.wrong_status", "This cannot be done while the order is `{status}`.")
        .with_param("status", &order.status)
}

/// Đơn đã ghi là giao lúc khác; thuế đã chốt theo lúc đó.
pub(crate) fn already_delivered(at: Timestamp) -> Error {
    Error::conflict(
        "orders.already_delivered",
        "This order is already recorded as delivered at {at}. Its tax is final, so the day can no longer change.",
    )
    .with_param("at", at)
}

/// Hàng đang được trừ khỏi kho cho đơn này.
pub(crate) fn being_shipped() -> Error {
    Error::conflict(
        "orders.being_shipped",
        "The goods of this order are leaving the warehouse right now. Look at the order again in a moment.",
    )
}

/// Không giữ được hàng cho đơn: người quyết giữ lại sau, hay huỷ.
pub(crate) fn goods_not_held() -> Error {
    Error::conflict(
        "orders.goods_not_held",
        "There are not enough goods for this order. Hold them again when they are in stock, or cancel it.",
    )
}

/// Chỉ đảo được dòng người ghi tay, và cổng chưa xác nhận.
pub(crate) fn not_reversible() -> Error {
    Error::conflict(
        "orders.payment_not_reversible",
        "Only a payment or refund that staff recorded by hand can be reversed, and not one that a payment gateway confirmed.",
    )
}

/// Đơn có hàng bán trên mạng mà không được nhận tiền mặt.
pub(crate) fn cash_not_allowed() -> Error {
    Error::conflict(
        "orders.cash_not_allowed",
        "This order has goods that may not be paid in cash, such as alcohol sold online. Take a bank transfer or another payment.",
    )
}

/// Đơn đến lấy tại cửa hàng, hay không có gì phải giao.
pub(crate) fn nothing_to_deliver() -> Error {
    Error::conflict("orders.nothing_to_deliver", "This order is not delivered to an address.")
}

pub(crate) fn not_paid() -> Error {
    Error::conflict("orders.not_paid", "The buyer has not paid all of this order yet.")
}

/// Giỏ không còn đủ hàng của lần đặt đang dở.
pub(crate) fn cart_changed() -> Error {
    Error::conflict(
        "orders.cart_changed",
        "The cart changed while the order was being placed. Nothing was ordered: show the cart again.",
    )
}

pub(crate) fn cart_empty() -> Error {
    Error::conflict("orders.cart_empty", "The cart is empty.")
}
