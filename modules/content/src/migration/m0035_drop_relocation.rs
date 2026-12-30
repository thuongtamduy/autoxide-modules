//! Bỏ hai bảng chỉ phục vụ việc tách / gộp khách, thứ core không còn từ 0.10.0: sổ hồ sơ tác giả đã xoá (m0033) và dấu khách vừa tách
//! (m0034). Lùi thì dựng lại hai bảng rỗng.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const ERASED: &str = "content_author_erased";
const SPLIT: &str = "content_split";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0035_drop_relocation"
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_table(ERASED);
        plan.drop_table(SPLIT);
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(ERASED)
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::timestamp_with_time_zone("erased_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_table(
            Table::new(SPLIT)
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::timestamp_with_time_zone("split_at"))
                .primary_key(["id"]),
        );
        plan.create_index(Index::unique("content_split_unique").on(SPLIT, ["tenant_id"]));
    }
}
