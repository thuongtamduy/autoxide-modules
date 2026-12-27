//! Khoản giảm trả bằng điểm: số điểm đã dùng, và phần của từng dòng hàng, để trả hàng thì đúng phần điểm của món đó quay về. Khoản giảm có sẵn: bỏ trống cả hai.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "orders_discount";

pub(crate) struct Points;

impl Migration for Points {
    fn name(&self) -> &'static str {
        "m0006_points"
    }

    fn up(&self, plan: &mut Plan) {
        for column in [schema::big_integer_null("points"), schema::text_null("lines")] {
            plan.alter_table(Alter::table(TABLE).add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        // Bản trước không biết nguồn `points`: để lại như một khoản giảm tay, vì số tiền đã bớt vẫn nằm trong tổng của đơn.
        plan.sql(
            "UPDATE \"orders_discount\" SET \"source\" = 'manual' WHERE \"source\" = 'points'",
        );
        for column in ["lines", "points"] {
            plan.alter_table(Alter::table(TABLE).drop_column(column));
        }
    }
}
