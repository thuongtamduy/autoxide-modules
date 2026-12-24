//! Sản phẩm và mọi phần của nó: chữ, biến thể, giá, danh mục, ảnh. Sản phẩm, chữ, biến thể có thùng rác: index duy nhất chỉ
//! tính dòng còn sống (`live_only`), nên sản phẩm trong thùng rác nhả SKU, mã vạch, slug.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_create_product"
    }

    fn up(&self, plan: &mut Plan) {
        product(plan);
        text(plan);
        variant(plan);
        price(plan);
        links(plan);
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "catalog_product_image",
            "catalog_product_category",
            "catalog_price",
            "catalog_variant",
            "catalog_product_text",
            "catalog_product",
        ] {
            plan.drop_table(table);
        }
    }
}

fn product(plan: &mut Plan) {
    plan.create_table(
        Table::new("catalog_product")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("kind", 16))
            .column(schema::string_len("status", 16))
            .column(schema::uuid_null("brand_id"))
            .column(schema::string_len_null("tax_category", 50))
            .column(schema::text("options"))
            .column(schema::timestamp_with_time_zone_null("first_active_at"))
            .column(schema::text("search_folded"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .soft_delete(),
    );
    // Danh sách theo id (thứ tự tạo): cả khách, theo nút, theo trạng thái (cũng là danh sách công khai), theo thương hiệu.
    for (name, columns) in [
        ("catalog_product_list_idx", &["tenant_id", "id"][..]),
        ("catalog_product_org_idx", &["tenant_id", "org_id", "id"]),
        ("catalog_product_status_idx", &["tenant_id", "status", "id"]),
        ("catalog_product_brand_idx", &["tenant_id", "brand_id", "id"]),
    ] {
        plan.create_index(
            Index::new(name).on("catalog_product", columns.iter().copied()).live_only(),
        );
    }
    plan.create_index(
        Index::new("catalog_product_trash_idx")
            .on("catalog_product", ["tenant_id", "id"])
            .trashed_only(),
    );
}

fn text(plan: &mut Plan) {
    plan.create_table(
        Table::new("catalog_product_text")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("product_id"))
            .column(schema::string_len("locale", 16))
            .column(schema::string_len("name", 200))
            .column(schema::string_len("slug", 200))
            .column(schema::string_len("summary", 1000))
            .column(schema::text("description"))
            .column(schema::string_len("unit", 30))
            .column(schema::text("search_folded"))
            .soft_delete(),
    );
    plan.create_index(
        Index::unique("catalog_product_text_slug_unique")
            .on("catalog_product_text", ["tenant_id", "locale", "slug"])
            .live_only(),
    );
    // Không `live_only`: cũng để đọc chữ của sản phẩm trong thùng rác.
    plan.create_index(
        Index::unique("catalog_product_text_locale_unique")
            .on("catalog_product_text", ["tenant_id", "product_id", "locale"]),
    );
}

fn variant(plan: &mut Plan) {
    plan.create_table(
        Table::new("catalog_variant")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("product_id"))
            .column(schema::string_len("sku", 64))
            .column(schema::string_len("sku_key", 64))
            .column(schema::string_len_null("barcode", 64))
            .column(schema::text("options"))
            .column(schema::string_len("option_key", 300))
            .column(schema::boolean("active"))
            .column(schema::uuid_null("image_file_id"))
            .column(schema::integer_null("weight_grams"))
            .column(schema::integer_null("length_mm"))
            .column(schema::integer_null("width_mm"))
            .column(schema::integer_null("height_mm"))
            .soft_delete(),
    );
    // Hai request cùng lúc không thể cùng lấy một SKU hay mã vạch: database quyết, không phải câu đọc trước.
    plan.create_index(
        Index::unique("catalog_variant_sku_unique")
            .on("catalog_variant", ["tenant_id", "sku_key"])
            .live_only(),
    );
    plan.create_index(
        Index::unique("catalog_variant_barcode_unique")
            .on("catalog_variant", ["tenant_id", "barcode"])
            .live_only(),
    );
    plan.create_index(
        Index::unique("catalog_variant_options_unique")
            .on("catalog_variant", ["tenant_id", "product_id", "option_key"]),
    );
}

fn price(plan: &mut Plan) {
    plan.create_table(
        Table::new("catalog_price")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::string_len("currency", 3))
            .column(schema::big_integer("amount_minor"))
            .column(schema::big_integer_null("compare_at_minor"))
            .column(schema::boolean("tax_included")),
    );
    plan.create_index(
        Index::unique("catalog_price_variant_unique")
            .on("catalog_price", ["tenant_id", "variant_id", "currency"]),
    );
}

fn links(plan: &mut Plan) {
    plan.create_table(
        Table::new("catalog_product_category")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("product_id"))
            .column(schema::uuid("category_id"))
            .column(schema::integer("sort_order")),
    );
    plan.create_index(
        Index::unique("catalog_product_category_unique")
            .on("catalog_product_category", ["tenant_id", "product_id", "category_id"]),
    );
    plan.create_index(
        Index::new("catalog_product_category_category_idx")
            .on("catalog_product_category", ["tenant_id", "category_id", "product_id"]),
    );
    plan.create_table(
        Table::new("catalog_product_image")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("product_id"))
            .column(schema::uuid("file_id"))
            .column(schema::integer("sort_order")),
    );
    plan.create_index(
        Index::unique("catalog_product_image_unique")
            .on("catalog_product_image", ["tenant_id", "product_id", "file_id"]),
    );
}
