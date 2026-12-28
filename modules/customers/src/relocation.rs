//! Tách một nhánh thành khách riêng, gộp hai khách (`Manifest::relocation` của core): từng bảng, từng loại job đi theo thế nào. Lý do và việc người vận hành
//! làm trước / sau: `docs/DECISIONS.md`.

use autoxide_kernel::tenancy::{OnSplit, Relocation};

use crate::duplicates;
use crate::loyalty::{daily, joining};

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
        // Chương trình khách hàng thường xuyên: một cho mỗi khách thuê. Tách thì bên mới có bản chép của mọi quy tắc, nên điểm và hạng của khách đi theo vẫn dùng được như cũ. Gộp thì chương
        // trình của khách thuê NHẬN ở lại; điểm sang nguyên số, nguyên giá trị (`customers_points_bucket`), hạng xét lại theo quy tắc ở đó.
        .one_per_tenant(&["customers_loyalty"], OnSplit::Copy)
        .follow("customers_loyalty_version", "program_id", "customers_loyalty")
        .follow("customers_loyalty_tier", "version_id", "customers_loyalty_version")
        // Điểm đi theo KHÁCH, không theo đơn: đơn có thể ở lại hay sang khách thuê khác (`loyalty/orders.rs`).
        .follow("customers_member", "customer_id", "customers_customer")
        .sealed("customers_member", "identity_number", joining::PURPOSE, "customer_id")
        .follow("customers_points_bucket", "customer_id", "customers_customer")
        .follow("customers_points_entry", "customer_id", "customers_customer")
        .follow("customers_points_order", "customer_id", "customers_customer")
        .follow("customers_points_fact", "customer_id", "customers_customer")
        .follow("customers_tier_change", "customer_id", "customers_customer")
        // Dấu của một lần đặt đang dở, sống vài phút.
        .ephemeral(&["customers_points_mark"])
        // Lượt kiểm của cả khách thuê; bên nhận có lượt của mình.
        .stay_jobs(&[
            duplicates::KIND,
            daily::RECONCILE,
            daily::START_DAY,
            daily::ROUND,
            daily::CATCH_UP,
        ])
}
