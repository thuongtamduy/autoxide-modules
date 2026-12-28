//! Hồ sơ đã gỡ tài khoản nhớ email, số nào do chủ tài khoản tự gõ mà chưa ai kiểm. Dòng có trước migration này chưa từng gỡ tài khoản nên mang `false`.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "customers_customer";
const COLUMNS: [&str; 2] = ["email_unchecked", "phone_unchecked"];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_unchecked_contacts"
    }

    fn up(&self, plan: &mut Plan) {
        for column in COLUMNS {
            plan.alter_table(
                Alter::table(TABLE).add_column(schema::boolean(column).default(false)),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in COLUMNS {
            plan.alter_table(Alter::table(TABLE).drop_column(column));
        }
    }
}
