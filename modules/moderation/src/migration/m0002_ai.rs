//! Quét bằng AI: cài đặt của khách, bản ghi nào AI đã xem hay đang chờ, và bảng đếm tần suất (gợi ý lúc nhập, thử khoá).
//!
//! Khoá chính của `moderation_ai_check` là (khách, id) như `moderation_item`: ID suy ra từ bản ghi, mà bản ghi có thể được chép khi tách khách.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const HELPERS: &[HelperTable] = &[HelperTable::Throttle];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_ai"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("moderation_ai")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len("model", 100))
                .column(schema::text("api_key"))
                .column(schema::string_len("key_hint", 4))
                .column(schema::boolean("texts"))
                .column(schema::boolean("pictures"))
                .column(schema::integer("daily_limit"))
                .column(schema::string_len_null("notice_version", 32))
                .column(schema::timestamp_with_time_zone_null("accepted_at"))
                .column(schema::string_len_null("stopped", 16))
                .column(schema::timestamp_with_time_zone_null("stopped_at"))
                .column(schema::timestamp_with_time_zone_null("paused_until"))
                .column(schema::integer("busy_count"))
                .column(schema::integer("broken_count"))
                .column(schema::string_len("used_on", 10))
                .column(schema::integer("used"))
                .column(schema::timestamp_with_time_zone_null("job_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("moderation_ai_tenant_unique").on("moderation_ai", ["tenant_id"]),
        );

        plan.create_table(
            Table::new("moderation_ai_check")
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
                .primary_key(["tenant_id", "id"]),
        );
        // Hàng chờ.
        plan.create_index(
            Index::new("moderation_ai_check_due_idx")
                .on("moderation_ai_check", ["tenant_id", "due_at", "id"]),
        );
        // Dọn dòng của bản ghi không còn, từng loại.
        plan.create_index(
            Index::new("moderation_ai_check_kind_idx")
                .on("moderation_ai_check", ["tenant_id", "kind", "id"]),
        );
        plan.create_index(
            Index::new("moderation_ai_check_unit_idx")
                .on("moderation_ai_check", ["tenant_id", "org_id", "id"]),
        );
        helper_tables(plan, "moderation", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "moderation", HELPERS);
        plan.drop_table("moderation_ai_check");
        plan.drop_table("moderation_ai");
    }
}
