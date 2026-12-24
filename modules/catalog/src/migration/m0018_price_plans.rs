//! Bảng giá theo nhóm khách, và giá đặt riêng: hẹn giờ, tạm thời, của cửa hàng, của bảng giá (`price_plans.rs`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0018_price_plans"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_price_list")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 200))
                .column(schema::boolean("active"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        for (name, columns) in [
            ("catalog_price_list_list_idx", &["tenant_id", "id"][..]),
            ("catalog_price_list_org_idx", &["tenant_id", "org_id", "id"]),
        ] {
            plan.create_index(Index::new(name).on("catalog_price_list", columns.iter().copied()));
        }
        plan.create_table(
            Table::new("catalog_price_plan")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("product_id"))
                .column(schema::uuid("variant_id"))
                .column(schema::string_len("currency", 3))
                .column(schema::uuid_null("price_list_id"))
                .column(schema::boolean("temporary"))
                .column(schema::big_integer("amount_minor"))
                .column(schema::boolean("tax_included"))
                .column(schema::timestamp_with_time_zone("starts_at"))
                .column(schema::timestamp_with_time_zone_null("ends_at"))
                .column(schema::string_len("state", 16))
                .column(schema::timestamp_with_time_zone_null("due_at"))
                .column(schema::big_integer_null("before_minor"))
                .column(schema::uuid("batch_id"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        for (name, columns) in [
            ("catalog_price_plan_list_idx", &["tenant_id", "id"][..]),
            ("catalog_price_plan_org_idx", &["tenant_id", "org_id", "id"]),
            ("catalog_price_plan_product_idx", &["tenant_id", "product_id", "id"]),
            ("catalog_price_plan_price_list_idx", &["tenant_id", "price_list_id", "id"]),
            // Tính giá: các giá riêng của những biến thể này chưa kết thúc.
            ("catalog_price_plan_variant_idx", &["tenant_id", "variant_id", "ends_at"]),
            // Việc ghi sổ đã tới lúc.
            ("catalog_price_plan_due_idx", &["tenant_id", "due_at"]),
        ] {
            plan.create_index(Index::new(name).on("catalog_price_plan", columns.iter().copied()));
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_price_plan");
        plan.drop_table("catalog_price_list");
    }
}
