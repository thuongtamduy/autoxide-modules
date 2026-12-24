//! Mọi bảng của bước 1: mục cần xem lại, từ khoá của cửa hàng, từ mặc định đã tắt, trạng thái của khách, lượt quét lại.
//!
//! `moderation_keyword`, `moderation_switch` được CHÉP khi tách khách; `moderation_item` có ID suy ra từ bản ghi, mà bản ghi cũng có thể được
//! chép. Nên khoá chính của chúng là (khách, id), không thì hai nhánh không tách được vào cùng một database.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("moderation_item")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("kind", 64))
                .column(schema::uuid("record_id"))
                .column(schema::string_len("status", 16))
                .column(schema::text("marks"))
                .column(schema::timestamp_with_time_zone("opened_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        // Tìm mục của các bản ghi vừa đổi. Một bản ghi một mục là do ID suy ra từ bản ghi, tức do khoá chính giữ: thêm một index duy nhất ở đây thì
        // hai lượt quét mở cùng một mục có thể vấp nó thay vì khoá chính, và `ON CONFLICT` không đỡ được.
        plan.create_index(
            Index::new("moderation_item_record_idx")
                .on("moderation_item", ["tenant_id", "kind", "record_id"]),
        );
        // Danh sách theo trạng thái, và thêm loại.
        plan.create_index(
            Index::new("moderation_item_list_idx")
                .on("moderation_item", ["tenant_id", "status", "opened_at", "id"]),
        );
        plan.create_index(
            Index::new("moderation_item_kind_idx")
                .on("moderation_item", ["tenant_id", "status", "kind", "opened_at", "id"]),
        );
        plan.create_index(
            Index::new("moderation_item_unit_idx")
                .on("moderation_item", ["tenant_id", "org_id", "id"]),
        );

        plan.create_table(
            Table::new("moderation_keyword")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("phrase", 80))
                .column(schema::string_len("phrase_key", 160))
                .column(schema::string_len_null("group_code", 64))
                .column(schema::boolean("match_accents"))
                .column(schema::text("except_phrases"))
                .column(schema::boolean("enabled"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        // Danh sách sắp theo chữ, và mỗi từ một dòng.
        plan.create_index(
            Index::unique("moderation_keyword_phrase_unique")
                .on("moderation_keyword", ["tenant_id", "phrase_key"]),
        );

        plan.create_table(
            Table::new("moderation_switch")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("code", 128))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("moderation_switch_code_unique")
                .on("moderation_switch", ["tenant_id", "code"]),
        );

        plan.create_table(
            Table::new("moderation_state")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::big_integer("revision"))
                .column(schema::string_len("pack_version", 32))
                .column(schema::timestamp_with_time_zone_null("notified_at"))
                .column(schema::timestamp_with_time_zone_null("notice_at")),
        );
        plan.create_index(
            Index::unique("moderation_state_tenant_unique").on("moderation_state", ["tenant_id"]),
        );

        plan.create_table(
            Table::new("moderation_rescan")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("reason", 16))
                .column(schema::string_len("status", 16))
                .column(schema::string_len("kind", 64))
                .column(schema::uuid("after_id"))
                .column(schema::integer("part"))
                .column(schema::big_integer("checked"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .column(schema::timestamp_with_time_zone_null("finished_at")),
        );
        plan.create_index(
            Index::new("moderation_rescan_list_idx").on("moderation_rescan", ["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("moderation_rescan_status_idx")
                .on("moderation_rescan", ["tenant_id", "status"]),
        );
        helper_tables(plan, "moderation", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "moderation", HELPERS);
        for table in [
            "moderation_rescan",
            "moderation_state",
            "moderation_switch",
            "moderation_keyword",
            "moderation_item",
        ] {
            plan.drop_table(table);
        }
    }
}
