//! Dấu "đã báo chưa" và lý do chính của hàng sắp / đã bị ngừng bán (`readiness/notice.rs`). Dòng có trước migration này mang NULL: hàng đã ngừng
//! từ trước thì không báo lại chuyện cũ; hàng đang được cảnh báo thì lượt kiểm tới ghi lại và báo một lần.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "catalog_sale_issue";
const INDEX: &str = "catalog_sale_issue_notice_idx";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0026_sale_notice"
    }

    fn up(&self, plan: &mut Plan) {
        for column in [schema::string_len_null("reason", 16), schema::uuid_null("notice_id")] {
            plan.alter_table(Alter::table(TABLE).add_column(column));
        }
        plan.create_index(Index::new(INDEX).on(TABLE, ["tenant_id", "notice_id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, TABLE);
        for column in ["notice_id", "reason"] {
            plan.alter_table(Alter::table(TABLE).drop_column(column));
        }
    }
}
