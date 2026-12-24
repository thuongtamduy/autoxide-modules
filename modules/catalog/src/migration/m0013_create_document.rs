//! Giấy tờ của hàng hoá và của cơ sở kinh doanh, có hạn (`documents.rs`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_create_document"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_document")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("kind", 60))
                .column(schema::string_len("number", 100))
                .column(schema::string_len("issuer", 200))
                .column(schema::string_len("holder", 200))
                .column(schema::date_null("issued_on"))
                .column(schema::date_null("expires_on"))
                .column(schema::boolean("whole_unit"))
                .column(schema::uuid_null("file_id"))
                .column(schema::string_len("note", 1000))
                .column(schema::timestamp_with_time_zone_null("confirmed_at"))
                .column(schema::date_null("withdrawn_on"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        for (name, columns) in [
            ("catalog_document_list_idx", &["tenant_id", "id"][..]),
            ("catalog_document_org_idx", &["tenant_id", "org_id", "id"]),
            // Giấy tờ chung của một nút: hỏi mỗi lần kiểm điều kiện bán.
            ("catalog_document_unit_idx", &["tenant_id", "whole_unit", "org_id"]),
        ] {
            plan.create_index(Index::new(name).on("catalog_document", columns.iter().copied()));
        }
        plan.create_table(
            Table::new("catalog_document_product")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("document_id"))
                .column(schema::uuid("product_id")),
        );
        plan.create_index(
            Index::unique("catalog_document_product_unique")
                .on("catalog_document_product", ["tenant_id", "document_id", "product_id"]),
        );
        plan.create_index(
            Index::new("catalog_document_product_product_idx")
                .on("catalog_document_product", ["tenant_id", "product_id", "document_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_document_product");
        plan.drop_table("catalog_document");
    }
}
