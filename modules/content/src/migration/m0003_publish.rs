//! Đăng bài: bản đã đăng (`content_published`) tách khỏi bản nháp (`content_entry`).
//!
//! `content_entry` thêm `has_unpublished_changes` (bản nháp có thay đổi người đọc chưa thấy) và `published_at` (ngày
//! đăng lần đầu, giữ qua các lần gỡ / đăng lại). Bản đã đăng là một dòng riêng mỗi mục, chỉ có khi mục đang đăng:
//! sửa bản nháp không đổi gì người đọc thấy cho tới khi đăng lại.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_publish"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chạy một thao tác mỗi câu `ALTER TABLE`: mỗi cột một `Alter`. Mục đã có là nháp chưa đăng.
        plan.alter_table(
            Alter::table("content_entry")
                .add_column(schema::boolean("has_unpublished_changes").default(false)),
        );
        plan.alter_table(
            Alter::table("content_entry")
                .add_column(schema::timestamp_with_time_zone_null("published_at")),
        );
        plan.create_table(
            Table::new("content_published")
                // Một mục một bản đã đăng: id của mục là khoá chính (UUIDv7, duy nhất mọi khách).
                .column(schema::pk_uuid("entry_id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("title", 200))
                .column(schema::string_len("slug", 200))
                .column(schema::string_len("excerpt", 1000))
                .column(schema::text("body"))
                .column(schema::integer("word_count"))
                .column(schema::integer("reading_time_minutes"))
                .column(schema::timestamp_with_time_zone("published_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một địa chỉ công khai một bài: bản nháp đổi slug rồi chưa đăng lại thì slug cũ vẫn thuộc bản đã đăng, mục
        // khác không đăng chồng lên được (database chặn cả khi hai lệnh đăng tới cùng lúc).
        plan.create_index(
            Index::unique("content_published_slug_unique")
                .on("content_published", ["tenant_id", "kind", "locale", "slug"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        // Bản trước chỉ biết bản nháp. Để nguyên trạng thái thì nâng lại, mục mang `published` mà không có bản đã đăng: quản
        // trị thấy "đang đăng", website trả 404. Về nháp là đúng với dữ liệu còn lại: nội dung còn, người dùng đăng lại.
        plan.sql("UPDATE content_entry SET status = 'draft' WHERE status <> 'draft'");
        plan.drop_table("content_published");
        for column in ["published_at", "has_unpublished_changes"] {
            plan.alter_table(Alter::table("content_entry").drop_column(column));
        }
    }
}
