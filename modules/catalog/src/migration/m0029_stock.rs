//! Còn hay hết hàng, ghi lại từ event của `inventory` để lọc danh sách (`stock.rs`). Kho lập trước migration này thì chưa có dòng nào ở đây cho tới
//! event kế tiếp của nó.

use autoxide_kernel::migration::prelude::*;

const STOCK: &str = "catalog_stock";
const PLACE: &str = "catalog_stock_place";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0029_stock"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(STOCK)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("warehouse_id"))
                .column(schema::uuid("variant_id"))
                .column(schema::boolean("in_stock"))
                .column(schema::big_integer("sequence"))
                .column(schema::timestamp_with_time_zone("told_at")),
        );
        // Mọi câu hỏi ở đây bắt đầu từ biến thể.
        plan.create_index(
            Index::unique("catalog_stock_slot_unique")
                .on(STOCK, ["tenant_id", "variant_id", "warehouse_id"]),
        );
        plan.create_table(
            Table::new(PLACE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::boolean("active"))
                .column(schema::string_len("serves", 16))
                .column(schema::timestamp_with_time_zone("told_at")),
        );
        plan.create_index(
            Index::new("catalog_stock_place_org_idx").on(PLACE, ["tenant_id", "org_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        // Hai loại quy tắc của cửa hàng có từ bản này: bản trước không đọc được chúng.
        plan.sql("DELETE FROM catalog_rule WHERE kind IN ('age_declaration', 'no_cash')");
        plan.drop_table(PLACE);
        plan.drop_table(STOCK);
    }
}
