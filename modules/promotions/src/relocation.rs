//! Tách một nhánh thành khách riêng, gộp hai khách: từng bảng, từng loại job đi theo thế nào. Bảng, loại job mới thì khai vào đây.
//!
//! **Chương trình** đi theo nút của nó, cùng mã, lượt dùng, công tắc: các con số đếm luôn khớp với các lượt ở cùng một chỗ. **Sổ đơn** đi theo nút bán, cùng đơn của `orders`. Nên khi một nhánh
//! tách ra mà đơn của nó dùng chương trình của nút trên, đơn ở bên này, lượt ở bên kia: đơn giữ nguyên khoản giảm đã chép, còn huỷ đơn sau đó không trả lượt được nữa (chương trình
//! đếm dư một lượt, không bao giờ cho dư). Gộp về thì khớp lại (`uses::align_uses`).

use autoxide_kernel::job::Job as _;
use autoxide_kernel::tenancy::Relocation;

use crate::batches::MakeCodes;
use crate::jobs::{RECONCILE, START_DAY};
use crate::notice::Tell;
use crate::people::MatchBuyers;

/// Event của core, ghi ở khách NHẬN dữ liệu khi lượt tách / gộp đã xong.
pub(crate) const FINISHED: &str = "kernel.relocation_finished";

pub(crate) fn relocation() -> Relocation {
    Relocation::new()
        .by_org(&["promotions_program", "promotions_order"])
        // Mức giảm tối đa và thương nhân đặt ở nút trên vẫn phải giữ cho nhánh vừa tách: không thì chương trình đang chạy của nó bỗng giảm quá mức.
        .binding_below(&["promotions_settings"])
        .follow("promotions_switch", "program_id", "promotions_program")
        .follow("promotions_batch", "program_id", "promotions_program")
        .follow("promotions_code", "program_id", "promotions_program")
        .follow("promotions_use", "program_id", "promotions_program")
        .stay_jobs(&[MakeCodes::KIND, MatchBuyers::KIND, RECONCILE, START_DAY, Tell::KIND])
}
