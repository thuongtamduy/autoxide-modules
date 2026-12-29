//! Dấu "khách này vừa tách ra lúc nào" (`split_mark.rs`): lượt tách ghi, việc dọn sau tách đọc rồi xoá. Bảng thường rỗng. Lùi là mất dấu: khách
//! vừa tách mà chưa kịp dọn thì không được báo lại các bài đang chờ duyệt.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "content_split";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0034_split_mark"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::timestamp_with_time_zone("split_at"))
                .primary_key(["id"]),
        );
        plan.create_index(Index::unique("content_split_unique").on(TABLE, ["tenant_id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
    }
}
