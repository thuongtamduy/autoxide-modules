//! Sổ lịch sử giá, chỉ thêm (`price_plans/ledger.rs` là nơi duy nhất ghi, không nơi nào sửa hay xoá); và giá niêm yết biết nó áp dụng
//! từ lúc nào (`applies_from`; `NULL`: đặt từ trước khi có cột này, coi như từ xưa).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0017_price_history"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("catalog_price")
                .add_column(schema::timestamp_with_time_zone_null("applies_from")),
        );
        plan.create_table(
            Table::new("catalog_price_history")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("product_id"))
                .column(schema::uuid("variant_id"))
                .column(schema::string_len("currency", 3))
                .column(schema::uuid_null("price_list_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::big_integer_null("amount_minor"))
                .column(schema::boolean("tax_included"))
                .column(schema::timestamp_with_time_zone("effective_at"))
                .column(schema::uuid_null("plan_id"))
                .column(schema::uuid_null("batch_id"))
                .column(schema::timestamp_with_time_zone("recorded_at")),
        );
        // Danh sách theo id (thứ tự ghi): cả khách, theo phạm vi nút, theo sản phẩm, theo biến thể.
        for (name, columns) in [
            ("catalog_price_history_list_idx", &["tenant_id", "id"][..]),
            ("catalog_price_history_org_idx", &["tenant_id", "org_id", "id"]),
            ("catalog_price_history_product_idx", &["tenant_id", "product_id", "id"]),
            ("catalog_price_history_variant_idx", &["tenant_id", "variant_id", "id"]),
        ] {
            plan.create_index(
                Index::new(name).on("catalog_price_history", columns.iter().copied()),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_price_history");
        plan.alter_table(Alter::table("catalog_price").drop_column("applies_from"));
    }
}
