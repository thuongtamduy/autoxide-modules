//! Tách một nhánh thành khách riêng, gộp hai khách: từng bảng, từng loại job đi theo thế nào. Bảng, loại job mới thì khai vào đây.
//!
//! Kiện đi theo nút bán của nó, cùng chỗ với đơn (`orders_order` cũng đi theo nút bán), nên kiện và đơn không bao giờ ở hai khách. Cách giao, nơi gửi ở nút trên thì ở lại; vùng của nút
//! trên mà bảng phí của nhánh đang dùng thì được chép sang.

use autoxide_kernel::job::Job as _;
use autoxide_kernel::tenancy::Relocation;

use crate::jobs::{FollowUpdates, RECONCILE, START_DAY, WorkUpdates};

/// Event của core, ghi ở khách NHẬN dữ liệu khi lượt tách / gộp đã xong.
pub(crate) const FINISHED: &str = "kernel.relocation_finished";

pub(crate) fn relocation() -> Relocation {
    Relocation::new()
        .by_org(&[
            "shipping_service",
            "shipping_switch",
            "shipping_tariff",
            "shipping_sender",
            "shipping_account",
            "shipping_parcel",
            "shipping_update",
            "shipping_cash",
        ])
        .shared_from_above("shipping_zone", &[("shipping_rate", "zone_id")])
        .follow("shipping_rate", "tariff_id", "shipping_tariff")
        .follow("shipping_parcel_line", "parcel_id", "shipping_parcel")
        .follow("shipping_history", "parcel_id", "shipping_parcel")
        // Khách nhận tự xem lại mọi việc dở khi nghe `FINISHED`.
        .stay_jobs(&[RECONCILE, START_DAY, WorkUpdates::KIND, FollowUpdates::KIND])
}
