//! Bộ sưu tập: chọn tay có thứ tự, hay theo điều kiện.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_collections"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_collection")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::text_null("rules"))
                .column(schema::boolean("visible"))
                .column(schema::timestamp_with_time_zone_null("starts_at"))
                .column(schema::timestamp_with_time_zone_null("ends_at"))
                .column(schema::integer("sort_order"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Danh sách theo thứ tự hiển thị: cả khách, theo phạm vi nút.
        for (name, columns) in [
            ("catalog_collection_list_idx", &["tenant_id", "sort_order", "id"][..]),
            ("catalog_collection_org_idx", &["tenant_id", "org_id", "sort_order", "id"]),
        ] {
            plan.create_index(Index::new(name).on("catalog_collection", columns.iter().copied()));
        }
        text(plan);
        product(plan);
        // Điều kiện "hàng mới": mở bán lần đầu từ lúc nào.
        plan.create_index(
            Index::new("catalog_product_first_active_idx")
                .on("catalog_product", ["tenant_id", "status", "first_active_at"])
                .live_only(),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("catalog_product_first_active_idx", "catalog_product");
        plan.drop_table("catalog_collection_product");
        plan.drop_table("catalog_collection_text");
        plan.drop_table("catalog_collection");
    }
}

fn text(plan: &mut Plan) {
    plan.create_table(
        Table::new("catalog_collection_text")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("collection_id"))
            .column(schema::string_len("locale", 16))
            .column(schema::string_len("name", 200))
            .column(schema::string_len("slug", 200))
            .column(schema::text("description"))
            .column(schema::string_len("meta_title", 300))
            .column(schema::string_len("meta_description", 1000))
            .column(schema::boolean("noindex"))
            .column(schema::string_len("ai_label", 16)),
    );
    plan.create_index(
        Index::unique("catalog_collection_text_locale_unique")
            .on("catalog_collection_text", ["tenant_id", "collection_id", "locale"]),
    );
    plan.create_index(
        Index::unique("catalog_collection_text_slug_unique")
            .on("catalog_collection_text", ["tenant_id", "locale", "slug"]),
    );
}

fn product(plan: &mut Plan) {
    plan.create_table(
        Table::new("catalog_collection_product")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("collection_id"))
            .column(schema::uuid("product_id"))
            .column(schema::integer("priority")),
    );
    plan.create_index(
        Index::unique("catalog_collection_product_unique")
            .on("catalog_collection_product", ["tenant_id", "collection_id", "product_id"]),
    );
    // Trang công khai của bộ chọn tay.
    plan.create_index(
        Index::new("catalog_collection_product_list_idx")
            .on("catalog_collection_product", ["tenant_id", "collection_id", "priority", "id"]),
    );
    // Xoá hẳn một sản phẩm thì gỡ nó khỏi mọi bộ.
    plan.create_index(
        Index::new("catalog_collection_product_product_idx")
            .on("catalog_collection_product", ["tenant_id", "product_id"]),
    );
}
