//! File xuất CSV chờ tải về (`catalog_export`) và nội dung cắt khúc (`catalog_export_part`). Giữ một ngày.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0020_create_export"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_export")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 20))
                .column(schema::string_len("status", 20))
                .column(schema::string_len("filter", 500))
                .column(schema::text("units"))
                .column(schema::big_integer("row_count"))
                .column(schema::big_integer("size_bytes"))
                .column(schema::string_len_null("error_code", 100))
                .column(schema::uuid("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("finished_at")),
        );
        // Danh sách của một người, mới trước; và xoá khi tài khoản bị xoá.
        plan.create_index(
            Index::new("catalog_export_owner_idx")
                .on("catalog_export", ["tenant_id", "created_by", "id"]),
        );
        plan.create_table(
            Table::new("catalog_export_part")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("export_id"))
                .column(schema::integer("seq"))
                .column(schema::blob("data")),
        );
        plan.create_index(
            Index::unique("catalog_export_part_seq_unique")
                .on("catalog_export_part", ["tenant_id", "export_id", "seq"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_export_part");
        plan.drop_table("catalog_export");
    }
}
