//! Chuyên mục và thẻ: `content_term` (term), `content_term_text` (tên / slug / mô tả theo ngôn ngữ),
//! `content_entry_term` (bảng nối mục ↔ term của module, không foreign key — chỉ giữ ID) và `content_term_lock`
//! (một dòng mỗi khách, để đổi cây chuyên mục chạy lần lượt).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_create_term"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_term")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // `category` hay `tag`.
                .column(schema::string_len("kind", 16))
                .column(schema::uuid_null("parent_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Danh sách phân trang theo id: không lọc / lọc theo loại / lọc theo cha.
        plan.create_index(
            Index::new("content_term_list_idx").on("content_term", ["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("content_term_kind_idx").on("content_term", ["tenant_id", "kind", "id"]),
        );
        plan.create_index(
            Index::new("content_term_parent_idx")
                .on("content_term", ["tenant_id", "parent_id", "id"]),
        );

        plan.create_table(
            Table::new("content_term_text")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("term_id"))
                // Loại của term, chép sang để database giữ slug duy nhất theo (khách, loại, ngôn ngữ).
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("slug", 200))
                .column(schema::string_len("description", 2000)),
        );
        plan.create_index(
            Index::unique("content_term_text_slug_unique")
                .on("content_term_text", ["tenant_id", "kind", "locale", "slug"]),
        );
        // Mỗi term một dòng mỗi ngôn ngữ; cũng phục vụ đọc mọi bản dịch của một term.
        plan.create_index(
            Index::unique("content_term_text_locale_unique")
                .on("content_term_text", ["tenant_id", "term_id", "locale"]),
        );

        plan.create_table(
            Table::new("content_entry_term")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("entry_id"))
                .column(schema::uuid("term_id"))
                // Thứ tự gắn; chuyên mục đầu là chuyên mục chính.
                .column(schema::integer("sort_order")),
        );
        plan.create_index(
            Index::unique("content_entry_term_unique")
                .on("content_entry_term", ["tenant_id", "entry_id", "term_id"]),
        );
        // Xoá term: tìm mọi mục mang nó.
        plan.create_index(
            Index::new("content_entry_term_term_idx")
                .on("content_entry_term", ["tenant_id", "term_id", "entry_id"]),
        );

        plan.create_table(
            Table::new("content_term_lock")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id")),
        );
        plan.create_index(
            Index::unique("content_term_lock_unique").on("content_term_lock", ["tenant_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_term_lock");
        plan.drop_table("content_entry_term");
        plan.drop_table("content_term_text");
        plan.drop_table("content_term");
    }
}
