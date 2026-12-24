//! Thành phần của combo (`catalog_bundle_item`) và sản phẩm gợi ý mua kèm chọn tay (`catalog_related`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0021_bundles_related"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_bundle_item")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("product_id"))
                .column(schema::uuid("variant_id"))
                .column(schema::uuid("component_id"))
                .column(schema::integer("quantity"))
                .column(schema::integer("sort_order")),
        );
        // Danh sách công khai dò thành phần của từng biến thể qua index này.
        plan.create_index(
            Index::unique("catalog_bundle_item_unique")
                .on("catalog_bundle_item", ["tenant_id", "variant_id", "component_id"]),
        );
        plan.create_index(
            Index::new("catalog_bundle_item_product_idx")
                .on("catalog_bundle_item", ["tenant_id", "product_id"]),
        );
        // "Biến thể này nằm trong combo nào".
        plan.create_index(
            Index::new("catalog_bundle_item_component_idx")
                .on("catalog_bundle_item", ["tenant_id", "component_id"]),
        );
        plan.create_table(
            Table::new("catalog_related")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("product_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::uuid("related_id"))
                .column(schema::integer("sort_order")),
        );
        plan.create_index(
            Index::unique("catalog_related_unique")
                .on("catalog_related", ["tenant_id", "product_id", "kind", "related_id"]),
        );
        // Xoá hẳn một sản phẩm thì gỡ nó khỏi gợi ý của sản phẩm khác.
        plan.create_index(
            Index::new("catalog_related_related_idx")
                .on("catalog_related", ["tenant_id", "related_id"]),
        );
        // Danh sách combo, và danh sách sản phẩm lọc theo loại.
        plan.create_index(
            Index::new("catalog_product_kind_idx")
                .on("catalog_product", ["tenant_id", "kind", "id"])
                .live_only(),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("catalog_product_kind_idx", "catalog_product");
        plan.drop_table("catalog_related");
        plan.drop_table("catalog_bundle_item");
    }
}
