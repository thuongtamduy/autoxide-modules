//! Bảng `content_author` (hồ sơ tác giả) và `content_entry_author` (bảng nối: tác giả của một mục, theo thứ tự).
//!
//! Chỉ giữ ID sang module khác: `photo_file_id` (file của module `files`) và `user_id` (tài khoản của `auth`) không có
//! foreign key. Hai bảng cùng module nên được truy vấn chung, nhưng vẫn không dùng foreign key (xoá đi qua service để
//! ghi event và chạy giống nhau trên hai database).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_create_author"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_author")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("slug", 200))
                .column(schema::string_len("bio", 2000))
                .column(schema::uuid_null("photo_file_id"))
                .column(schema::uuid_null("user_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một địa chỉ một tác giả; database từ chối slug trùng kể cả khi hai request tới cùng lúc.
        plan.create_index(
            Index::unique("content_author_slug_unique").on("content_author", ["tenant_id", "slug"]),
        );
        // Một tài khoản một hồ sơ trong một khách (`user_id` rỗng thì không ràng buộc: NULL không coi là trùng ở cả
        // SQLite lẫn PostgreSQL). Cũng là index cho việc xoá hồ sơ khi tài khoản bị xoá.
        plan.create_index(
            Index::unique("content_author_user_unique")
                .on("content_author", ["tenant_id", "user_id"]),
        );
        // Danh sách tác giả, phân trang theo id (UUIDv7 = thứ tự tạo).
        plan.create_index(
            Index::new("content_author_list_idx").on("content_author", ["tenant_id", "id"]),
        );

        plan.create_table(
            Table::new("content_entry_author")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("entry_id"))
                .column(schema::uuid("author_id"))
                // Thứ tự hiển thị trong một mục, từ 0.
                .column(schema::integer("position")),
        );
        // Một tác giả một lần trong một mục; một vị trí một tác giả.
        plan.create_index(
            Index::unique("content_entry_author_pair_unique")
                .on("content_entry_author", ["tenant_id", "entry_id", "author_id"]),
        );
        plan.create_index(
            Index::unique("content_entry_author_position_unique")
                .on("content_entry_author", ["tenant_id", "entry_id", "position"]),
        );
        // Xoá tác giả: tìm các mục đang gắn.
        plan.create_index(
            Index::new("content_entry_author_author_idx")
                .on("content_entry_author", ["tenant_id", "author_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_entry_author");
        plan.drop_table("content_author");
    }
}
