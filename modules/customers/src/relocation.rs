//! Tách một nhánh thành khách riêng, gộp hai khách (`Manifest::relocation` của core): từng bảng, từng loại job đi theo thế nào. Lý do và việc người vận hành
//! làm trước / sau: `docs/DECISIONS.md`.

use autoxide_kernel::tenancy::Relocation;

use crate::duplicates;

/// Thêm bảng hay loại job mới thì thêm vào đây: bảng chưa khai chặn mọi lượt tách / gộp. Bảng phụ của kernel (`customers_events`, `_jobs`) core tự biết.
pub(crate) fn relocation() -> Relocation {
    Relocation::new()
        .by_org(&["customers_customer"])
        // Mọi thứ của một khách đi cùng khách đó. Khoá của `customers_contact` là chính email hay số: khi gộp mà hai bên cùng có người đó thì dòng của khách
        // nhận ở lại, hồ sơ kia được đánh dấu nghi trùng ở lượt kiểm sáng hôm sau (`duplicates.rs`).
        .follow("customers_contact", "customer_id", "customers_customer")
        .follow("customers_address", "customer_id", "customers_customer")
        .follow("customers_note", "customer_id", "customers_customer")
        .follow("customers_merged", "customer_id", "customers_customer")
        .follow("customers_customer_label", "customer_id", "customers_customer")
        // Nhóm, nhãn ở nút trên mà khách của nhánh đang mang thì được chép sang, từ đó mỗi bên sửa bản của mình.
        .shared_from_above("customers_group", &[("customers_customer", "group_id")])
        .shared_from_above("customers_label", &[("customers_customer_label", "label_id")])
        // Lượt kiểm của cả khách thuê; bên nhận có lượt của mình.
        .stay_jobs(&[duplicates::KIND])
}
