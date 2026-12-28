//! Sổ hồ sơ tác giả đã xoá theo yêu cầu (`authors_erased.rs`): chỉ ID hồ sơ và lúc xoá, để lượt gộp khách không đem hồ sơ trở lại.
//!
//! Khoá chính (khách, id) như `content_author` (m0031): hai khách trong một database có thể cùng xoá một hồ sơ dùng chung. Lùi là mất sổ:
//! hồ sơ đã xoá sẽ sống lại khi gộp một nhánh còn giữ bản chép của nó.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "content_author_erased";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0033_author_erased"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::timestamp_with_time_zone("erased_at"))
                .primary_key(["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
    }
}
