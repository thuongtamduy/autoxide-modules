//! Hàng số (`digital.rs`): file bán của từng biến thể, mỗi phiên bản một dòng, và điều kiện tải của biến thể.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0022_digital"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_digital_file")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("product_id"))
                .column(schema::uuid("variant_id"))
                .column(schema::uuid("item_id"))
                .column(schema::integer("version"))
                .column(schema::uuid("file_id"))
                .column(schema::text("name"))
                .column(schema::text("content_type"))
                .column(schema::big_integer("size_bytes"))
                .column(schema::string_len("sha256", 64))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("ended_at"))
                .column(schema::timestamp_with_time_zone_null("recalled_at")),
        );
        plan.create_index(
            Index::unique("catalog_digital_file_version_unique")
                .on("catalog_digital_file", ["tenant_id", "item_id", "version"]),
        );
        for (name, column) in [
            ("catalog_digital_file_product_idx", "product_id"),
            ("catalog_digital_file_variant_idx", "variant_id"),
        ] {
            plan.create_index(
                Index::new(name).on("catalog_digital_file", ["tenant_id", column, "id"]),
            );
        }
        for column in [
            schema::integer_null("download_max"),
            schema::integer_null("download_days"),
            schema::string_len("download_updates", 16).default("newer_versions"),
        ] {
            plan.alter_table(Alter::table("catalog_variant").add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["download_updates", "download_days", "download_max"] {
            plan.alter_table(Alter::table("catalog_variant").drop_column(column));
        }
        plan.drop_table("catalog_digital_file");
    }
}
