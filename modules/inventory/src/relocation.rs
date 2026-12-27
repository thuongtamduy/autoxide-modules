//! Tách một nhánh thành khách riêng, gộp hai khách: từng bảng, từng loại job đi theo thế nào. Bảng, loại job mới thì khai vào đây.
//!
//! Kho đi theo nút của nó, cùng số tồn, lô, sổ, phiếu và phần hàng ĐANG GIỮ ở kho đó, nên số của kho nào cũng còn khớp sổ ở khách mới.

use autoxide_kernel::job::Job as _;
use autoxide_kernel::tenancy::Relocation;

use crate::daily::START_DAY;
use crate::expiry::LetGoDue;
use crate::notice::{TellExpiring, TellLate, TellLow, TellTransfer};
use crate::replay::{FIRST, Replay};

/// Event của core, ghi ở khách NHẬN dữ liệu khi lượt tách / gộp đã xong.
pub(crate) const FINISHED: &str = "kernel.relocation_finished";

pub(crate) fn relocation() -> Relocation {
    Relocation::new()
        .by_org(&[
            "inventory_warehouse",
            "inventory_stock",
            "inventory_lot",
            "inventory_entry",
            "inventory_movement",
            // Theo kho, không theo lần giữ: phần giữ phải ở cùng chỗ với số tồn đã trừ nó.
            "inventory_reservation_line",
            "inventory_count",
            // Theo kho ĐI. Phiếu còn trên đường mà hai kho nằm hai bên thì không nhận được nữa: huỷ, hàng về kho đi.
            "inventory_transfer",
            "inventory_purchase",
            // Theo kho: chiếc đã sang kho khác thì kho đó có dòng riêng của nó.
            "inventory_serial",
            // Theo kho mà khoá thuộc về: gọi lại lệnh cũ ở khách mới không ghi lần nữa (ra phiếu cũ, hay 404 khi kho kia ở lại khách cũ).
            "inventory_request",
        ])
        // Nhà cung cấp ở nút TRÊN mà đơn mua của nhánh đang dùng thì chép sang; của chính nhánh thì đi.
        .shared_from_above("inventory_supplier", &[("inventory_purchase", "supplier_id")])
        // Lần giữ đi theo các dòng của nó; dòng nằm hai bên thì mỗi bên một bản. Đơn ở bên kia không trừ được phần ở bên này nữa: hết hạn hay nhả tay.
        // Gộp về thì bản của khách nhận ở lại, bản kia bị bỏ: không sao, vì trạng thái nằm ở các dòng, mà dòng chỉ có một bản (`standing.rs`).
        .held_by("inventory_reservation", "inventory_reservation_line", "reservation_id")
        // Khách mới chưa có dòng nên được phát lại; khách nhận khi gộp thì event `FINISHED` xếp một lượt.
        .ephemeral(&["inventory_replay"])
        .follow("inventory_transfer_line", "transfer_id", "inventory_transfer")
        .follow("inventory_count_line", "count_id", "inventory_count")
        .follow("inventory_purchase_line", "purchase_id", "inventory_purchase")
        .follow("inventory_serial_move", "serial_id", "inventory_serial")
        // Mỗi khách tự xếp lại: event `FINISHED` tính lại các lần giữ ở khách nhận và xếp lượt nhả.
        .stay_jobs(&[
            LetGoDue::KIND,
            START_DAY,
            TellLow::KIND,
            TellExpiring::KIND,
            TellTransfer::KIND,
            TellLate::KIND,
            Replay::KIND,
            FIRST,
        ])
}
