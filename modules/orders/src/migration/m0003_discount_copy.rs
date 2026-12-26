//! Khoản giảm giá giữ thêm bản chép của chương trình khuyến mại: tên của nó ở module kia, tính trên số tiền nào, cách tính; và khoản nào trừ vào phí giao.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "orders_discount";

pub(crate) struct DiscountCopy;

impl Migration for DiscountCopy {
    fn name(&self) -> &'static str {
        "m0003_discount_copy"
    }

    fn up(&self, plan: &mut Plan) {
        let columns = [
            schema::boolean("on_shipping").default(false),
            schema::string_len_null("reference", 100),
            schema::big_integer_null("base_minor"),
            schema::string_len_null("explanation", 500),
        ];
        for column in columns {
            plan.alter_table(Alter::table(TABLE).add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        // Bản trước chỉ biết khoản trừ vào tiền hàng: để lại thì các khoản của đơn cộng ra khác số đã giảm. Số tiền của phí giao vẫn còn ở phần của nó.
        plan.sql("DELETE FROM \"orders_discount\" WHERE \"on_shipping\"");
        for column in ["explanation", "base_minor", "reference", "on_shipping"] {
            plan.alter_table(Alter::table(TABLE).drop_column(column));
        }
    }
}
