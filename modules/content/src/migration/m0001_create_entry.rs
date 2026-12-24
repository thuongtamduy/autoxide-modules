//! Bảng `content_entry`. Mọi bảng của module `content` tên `content_…`.
//!
//! Viết bằng schema builder, không SQL: cùng migration chạy trên SQLite và PostgreSQL. `up` / `down` chỉ ghi các bước
//! vào `Plan`; kernel chạy chúng trong một transaction.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

/// Bảng phụ do kernel định nghĩa, module sở hữu: `content_events` (outbox sau `Outbox::record`).
const HELPERS: &[HelperTable] = &[HelperTable::Events];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_entry"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_entry")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("title", 200))
                .column(schema::string_len("slug", 200))
                .column(schema::string_len("excerpt", 1000))
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một địa chỉ một mục: database từ chối slug trùng, kể cả khi hai request tới cùng lúc. Mọi key và index của
        // bảng cấp khách bắt đầu bằng `tenant_id`.
        plan.create_index(
            Index::unique("content_entry_slug_unique")
                .on("content_entry", ["tenant_id", "kind", "locale", "slug"]),
        );
        // Danh sách mọi mục, phân trang theo id (UUIDv7 = thứ tự tạo).
        plan.create_index(
            Index::new("content_entry_list_idx").on("content_entry", ["tenant_id", "id"]),
        );
        // Danh sách lọc theo loại (`?kind=post`).
        plan.create_index(
            Index::new("content_entry_kind_idx").on("content_entry", ["tenant_id", "kind", "id"]),
        );
        // Xoá tài khoản: tìm mục người đó tạo để bỏ `created_by`.
        plan.create_index(
            Index::new("content_entry_created_by_idx")
                .on("content_entry", ["tenant_id", "created_by"]),
        );
        helper_tables(plan, "content", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "content", HELPERS);
        plan.drop_table("content_entry");
    }
}
