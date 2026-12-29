//! Lời khai quà theo giá vốn có được đối chiếu với giá vốn của kho không (`Program::cost_compared`). Lời khai có từ trước thì không: lúc đó chưa ai xét người khai có được xem giá vốn
//! không. Lùi rồi nâng lại thì cũng vậy, phải khai lại.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "promotions_program";
const COLUMN: &str = "cost_compared";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_compared_costs"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::boolean(COLUMN).default(false)));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).drop_column(COLUMN));
    }
}
