//! Bỏ nút (`org_id`) và index của nó khỏi `moderation_ai_check`: chỉ lượt chuyển dữ liệu giữa hai khách đọc nó. Ai xem được gì thì tính theo nút của
//! bản ghi gốc và của mục cần xem lại.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "moderation_ai_check";
const UNIT_INDEX: &str = "moderation_ai_check_unit_idx";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_drop_ai_unit"
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_index(UNIT_INDEX, TABLE);
        // migration-safety: lõi 0.10 đòi dừng mọi máy chủ của bản trước khi nâng cấp, nên không bản cũ nào còn đọc cột này.
        plan.alter_table(Alter::table(TABLE).drop_column("org_id"));
    }

    // Nút lấy lại từ mục của chính bản ghi đó; không có mục thì nút gốc (ID của nó là ID của khách), và bản cũ tự sửa ở lần xét bản ghi kế tiếp.
    // Dựng lại cả bảng để cột về đúng chỗ cũ và không nhận `NULL`; các index khác còn nguyên.
    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("org_id")));
        plan.sql(
            "UPDATE moderation_ai_check SET org_id = COALESCE((SELECT i.org_id FROM moderation_item i \
             WHERE i.tenant_id = moderation_ai_check.tenant_id AND i.kind = moderation_ai_check.kind \
             AND i.record_id = moderation_ai_check.record_id), tenant_id)",
        );
        plan.rebuild_table(Rebuild::to(before()));
        plan.create_index(Index::new(UNIT_INDEX).on(TABLE, ["tenant_id", "org_id", "id"]));
    }
}

/// `moderation_ai_check` như m0002 dựng.
fn before() -> Table {
    Table::new(TABLE)
        .column(schema::uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::string_len("kind", 64))
        .column(schema::uuid("record_id"))
        .column(schema::string_len("text_hash", 64))
        .column(schema::string_len("picture_hash", 64))
        .column(schema::text("verdicts"))
        .column(schema::timestamp_with_time_zone_null("due_at"))
        .column(schema::string_len("queued", 64))
        .column(schema::integer("attempts"))
        .column(schema::boolean("failed"))
        .column(schema::uuid("stamp"))
        .primary_key(["tenant_id", "id"])
}
