//! Thương hiệu (`catalog_brand`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_create_brand"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_brand")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 200))
                .column(schema::string("name_folded"))
                .column(schema::string_len("slug", 200))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("catalog_brand_slug_unique").on("catalog_brand", ["tenant_id", "slug"]),
        );
        // Danh sách A → Z: cả khách và theo phạm vi nút.
        plan.create_index(
            Index::new("catalog_brand_name_idx")
                .on("catalog_brand", ["tenant_id", "name_folded", "id"]),
        );
        plan.create_index(
            Index::new("catalog_brand_org_idx")
                .on("catalog_brand", ["tenant_id", "org_id", "name_folded", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_brand");
    }
}
