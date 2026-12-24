//! Bảng `menus_menu` và `menus_item`. Mọi bảng của module `menus` tên `menus_…`.
//!
//! Viết bằng schema builder, không SQL: cùng migration chạy trên SQLite và PostgreSQL.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

/// Bảng phụ do kernel định nghĩa, module sở hữu: `menus_events` (outbox sau `Outbox::record`).
const HELPERS: &[HelperTable] = &[HelperTable::Events];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_menu"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("menus_menu")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("location", 64))
                .column(schema::string_len("locale", 16))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một menu một (vị trí, ngôn ngữ): database từ chối trùng, kể cả khi hai request tới cùng lúc. Mọi key và
        // index của bảng cấp khách bắt đầu bằng `tenant_id`. Index này cũng phục vụ endpoint công khai.
        plan.create_index(
            Index::unique("menus_menu_location_unique")
                .on("menus_menu", ["tenant_id", "location", "locale"]),
        );
        // Danh sách menu, phân trang theo id (UUIDv7 = thứ tự tạo).
        plan.create_index(Index::new("menus_menu_list_idx").on("menus_menu", ["tenant_id", "id"]));

        plan.create_table(
            Table::new("menus_item")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("menu_id"))
                .column(schema::uuid_null("parent_id"))
                .column(schema::integer("position"))
                .column(schema::string_len("label", 200))
                .column(schema::string_len_null("url", 2048))
                .column(schema::uuid_null("entry_id"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // Đọc mọi mục của một menu (dựng cây trong bộ nhớ, tối đa 200 mục).
        plan.create_index(
            Index::new("menus_item_menu_idx").on("menus_item", ["tenant_id", "menu_id", "id"]),
        );
        helper_tables(plan, "menus", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "menus", HELPERS);
        plan.drop_table("menus_item");
        plan.drop_table("menus_menu");
    }
}
