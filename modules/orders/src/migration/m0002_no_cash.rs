//! Đơn có hàng không được nhận tiền mặt (rượu, bia bán trên mạng): ghi lúc đặt, để lúc thu tiền không ai ghi tiền mặt. Đơn có trước migration này
//! không biết được nên để `false`: tiền đã nhận của chúng vẫn ghi được như trước.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "orders_order";
const COLUMN: &str = "no_cash";

pub(crate) struct NoCash;

impl autoxide_kernel::migration::Migration for NoCash {
    fn name(&self) -> &'static str {
        "m0002_no_cash"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::boolean(COLUMN).default(false)));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).drop_column(COLUMN));
    }
}
