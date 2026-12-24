//! Lượng tịnh, hạn dùng, cách kho theo dõi của biến thể (`variants_facts.rs`) và bảo hành của sản phẩm (`variants_warranty.rs`). Dòng có
//! trước migration này: chưa khai gì, kho không theo dõi lô hay serial.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0025_measures"
    }

    fn up(&self, plan: &mut Plan) {
        for column in [
            schema::integer_null("net_value"),
            schema::string_len_null("net_unit", 8),
            schema::integer_null("net_count"),
            schema::integer_null("shelf_life_value"),
            schema::string_len_null("shelf_life_unit", 8),
            schema::boolean("track_lots").default(false),
            schema::boolean("track_serials").default(false),
            schema::boolean("track_expiry").default(false),
        ] {
            plan.alter_table(Alter::table("catalog_variant").add_column(column));
        }
        // JSON đã kiểm.
        plan.alter_table(Alter::table("catalog_product").add_column(schema::text_null("warranty")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("catalog_product").drop_column("warranty"));
        for column in [
            "track_expiry",
            "track_serials",
            "track_lots",
            "shelf_life_unit",
            "shelf_life_value",
            "net_count",
            "net_unit",
            "net_value",
        ] {
            plan.alter_table(Alter::table("catalog_variant").drop_column(column));
        }
    }
}
