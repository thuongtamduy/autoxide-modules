//! Tách một nhánh thành khách riêng, gộp hai khách: từng bảng, từng loại job đi theo thế nào. Bảng, loại job mới thì khai vào đây.
//!
//! Đơn đi theo nút bán của nó, cùng dòng, phần, tiền, lịch sử, yêu cầu trả hàng. Hàng đang giữ ở kho nào thì đi theo kho đó (`inventory`): tách khi còn đơn đang làm mà kho ở lại thì
//! đơn báo thiếu hàng, giữ lại bằng tay.

use autoxide_kernel::job::Job as _;
use autoxide_kernel::tenancy::Relocation;

use crate::jobs::{ExpireDue, RECONCILE, START_DAY};
use crate::notice::TellNew;
use crate::points::{CATCH_UP, TellPoints};

/// Event của core, ghi ở khách NHẬN dữ liệu khi lượt tách / gộp đã xong.
pub(crate) const FINISHED: &str = "kernel.relocation_finished";

pub(crate) fn relocation() -> Relocation {
    Relocation::new()
        // Giỏ là thứ tạm: người mua thêm lại được.
        .ephemeral(&["orders_cart", "orders_cart_line"])
        .by_org(&[
            "orders_order",
            "orders_payment",
            "orders_return",
            "orders_settings",
            "orders_shipping_method",
        ])
        .follow("orders_line", "order_id", "orders_order")
        .follow("orders_part", "order_id", "orders_order")
        .follow("orders_discount", "order_id", "orders_order")
        .follow("orders_return_line", "return_id", "orders_return")
        .follow("orders_history", "order_id", "orders_order")
        // Khách mới đếm tiếp từ số của khách cũ, nên không cấp lại số mà đơn mang sang đã có.
        .copy_on_split(&["orders_counter"])
        .stay_jobs(&[ExpireDue::KIND, RECONCILE, START_DAY, TellNew::KIND, CATCH_UP])
        .follow_jobs(TellPoints::KIND, "order_id", "orders_order")
}
