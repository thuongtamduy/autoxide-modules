//! Trang cha con: `content_entry` thêm `parent_id` (chỉ trang có) và `path` (địa chỉ tính sẵn từ slug các cấp của
//! bản nháp); `content_published` thêm `path` (địa chỉ người đọc dùng, từ slug các cấp của bản đã đăng); bảng khoá
//! `content_page_lock` (một dòng mỗi khách) để mọi việc đổi cây trang chạy lần lượt.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

/// Độ dài tối đa của `path`: 5 cấp × (slug 200 ký tự + `/`) = 1005, làm tròn lên.
const PATH_MAX_LENGTH: u32 = 1024;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_page_tree"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chạy một thao tác mỗi câu `ALTER TABLE`: mỗi cột một `Alter`. Cột bắt buộc thêm vào bảng đã có dòng
        // cần giá trị mặc định; điền đúng giá trị ngay sau.
        plan.alter_table(Alter::table("content_entry").add_column(schema::uuid_null("parent_id")));
        plan.alter_table(
            Alter::table("content_entry")
                .add_column(schema::string_len("path", PATH_MAX_LENGTH).default("")),
        );
        plan.alter_table(
            Alter::table("content_published")
                .add_column(schema::string_len("path", PATH_MAX_LENGTH).default("")),
        );
        // Mục đã có đều ở gốc (chưa có cha): địa chỉ là `/<slug>`. `||` nối chuỗi trên cả SQLite lẫn PostgreSQL.
        plan.sql("UPDATE content_entry SET path = '/' || slug");
        plan.sql("UPDATE content_published SET path = '/' || slug");
        // Danh sách lọc theo cha (phân trang theo id) và tìm trang con khi đổi cây.
        plan.create_index(
            Index::new("content_entry_parent_idx")
                .on("content_entry", ["tenant_id", "parent_id", "id"]),
        );
        // Tìm bài theo địa chỉ (`resolve` công khai). Duy nhất: phần cuối của địa chỉ là slug, mà slug đã duy nhất
        // trong các bản đã đăng cùng loại, cùng ngôn ngữ — index chỉ chặn thêm dữ liệu hỏng.
        plan.create_index(
            Index::unique("content_published_path_unique")
                .on("content_published", ["tenant_id", "kind", "locale", "path"]),
        );
        plan.create_table(
            Table::new("content_page_lock")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id")),
        );
        plan.create_index(
            Index::unique("content_page_lock_unique").on("content_page_lock", ["tenant_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_page_lock");
        // SQLite không bỏ được cột đang có index: bỏ index trước.
        plan.drop_index("content_published_path_unique", "content_published");
        plan.drop_index("content_entry_parent_idx", "content_entry");
        plan.alter_table(Alter::table("content_published").drop_column("path"));
        for column in ["path", "parent_id"] {
            plan.alter_table(Alter::table("content_entry").drop_column(column));
        }
    }
}
