//! Hồ sơ đã gỡ tài khoản nhớ email, số nào do chủ tài khoản tự gõ mà chưa ai kiểm; hồ sơ nào cũng nhớ email, số nào do máy ghi (AI agent, hệ thống khác) mà chưa người nào ghi hay
//! kiểm, và nó có từng của một tài khoản không. Dòng có trước migration này chưa từng gỡ tài khoản, và không biết ai ghi, nên mang `false`. Lùi rồi nâng lại thì các dấu cũng về `false`, dù
//! hồ sơ đã gỡ tài khoản: xem "Lùi `m0004` của `customers`" ở `docs/DECISIONS.md`.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "customers_customer";
const COLUMNS: [&str; 5] =
    ["email_unchecked", "phone_unchecked", "email_by_machine", "phone_by_machine", "had_account"];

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
