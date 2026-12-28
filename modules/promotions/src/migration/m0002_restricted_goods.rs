//! Hàng cửa hàng khai là luật cấm khuyến mại (`restricted.rs`). Dòng có từ trước chưa khai gì. Lùi thì lời khai mất, phải khai lại.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "promotions_settings";
const COLUMN: &str = "restricted_goods";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_restricted_goods"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::text(COLUMN).default("[]")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).drop_column(COLUMN));
    }
}
