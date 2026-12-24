//! Mục trỏ tới một trang của `catalog` (sản phẩm, danh mục, thương hiệu, bộ sưu tập): `catalog_kind` và `catalog_id`, luôn đi cùng nhau. Chỉ
//! giữ ID, không foreign key xuyên module; `catalog` có thể không được cài. Cả hai cột cho phép rỗng: mục cũ giữ nguyên.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_item_catalog"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chạy một thao tác mỗi câu `ALTER TABLE`: mỗi cột một `Alter`.
        for column in [schema::string_null("catalog_kind"), schema::uuid_null("catalog_id")] {
            plan.alter_table(Alter::table("menus_item").add_column(column));
        }
    }

    // Lùi: mục trỏ tới `catalog` mất đích, thành mục nhóm rỗng, website không hiện.
    fn down(&self, plan: &mut Plan) {
        for column in ["catalog_id", "catalog_kind"] {
            plan.alter_table(Alter::table("menus_item").drop_column(column));
        }
    }
}
