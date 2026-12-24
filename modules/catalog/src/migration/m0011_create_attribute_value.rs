//! Giá trị thuộc tính của sản phẩm và biến thể (`catalog_attribute_value`), và chỉ mục lọc dẫn xuất từ chúng cùng tuỳ chọn của
//! biến thể (`catalog_facet`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_create_attribute_value"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_attribute_value")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("product_id"))
                .column(schema::uuid("owner_id"))
                .column(schema::uuid("attribute_id"))
                .column(schema::string_len("code", 30))
                .column(schema::string_len("kind", 16))
                .column(schema::text("value")),
        );
        plan.create_index(Index::unique("catalog_attribute_value_unique").on(
            "catalog_attribute_value",
            ["tenant_id", "product_id", "owner_id", "attribute_id"],
        ));
        // "Thuộc tính này còn sản phẩm nào dùng không".
        plan.create_index(
            Index::new("catalog_attribute_value_attribute_idx")
                .on("catalog_attribute_value", ["tenant_id", "attribute_id", "product_id"]),
        );
        facet(plan);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_facet");
        plan.drop_table("catalog_attribute_value");
    }
}

fn facet(plan: &mut Plan) {
    plan.create_table(
        Table::new("catalog_facet")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("product_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::uuid("source_id"))
            .column(schema::string_len("code", 30))
            .column(schema::string_len("value", 50)),
    );
    // Theo biến thể: đếm trong một tập sản phẩm, dò từng biến thể của một trang danh sách, xoá theo biến thể.
    plan.create_index(
        Index::unique("catalog_facet_variant_unique")
            .on("catalog_facet", ["tenant_id", "variant_id", "source_id", "code", "value"]),
    );
    // Theo giá trị (hay khoảng số): mọi biến thể mang giá trị hiếm. Đủ cột nên không phải đọc bảng.
    plan.create_index(
        Index::new("catalog_facet_value_idx")
            .on("catalog_facet", ["tenant_id", "source_id", "code", "value", "variant_id"]),
    );
}
