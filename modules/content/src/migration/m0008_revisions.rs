//! Phiên bản (revision) của mục: bản chép các trường nội dung (tiêu đề, slug, tóm tắt, thân bài) ở một lúc, để xem lại
//! và khôi phục vào bản nháp (`revisions.rs`). Kèm bảng job của kernel (`content_jobs`) cho job dọn bản cũ.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

/// Bảng phụ do kernel định nghĩa, module sở hữu: `content_jobs` (hàng đợi job của module).
const HELPERS: &[HelperTable] = &[HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_revisions"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_revision")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Chỉ giữ ID của mục (cùng module, không foreign key: xoá mục thì service xoá các bản cùng transaction).
                .column(schema::uuid("entry_id"))
                // Vì sao có bản này: `created`, `published`, `unpublished`, `archived`, `restored`, `manual`, `auto`.
                .column(schema::string_len("reason", 16))
                .column(schema::string_len("title", 200))
                .column(schema::string_len("slug", 200))
                .column(schema::string_len("excerpt", 1000))
                .column(schema::text("body"))
                .column(schema::integer("word_count"))
                .column(schema::integer("reading_time_minutes"))
                // Bản được khôi phục từ đó (chỉ với `restored`).
                .column(schema::uuid_null("restored_from"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // Danh sách các bản của một mục, theo id (UUIDv7 = thứ tự lưu); cũng phục vụ "bản gần nhất" và job dọn.
        plan.create_index(
            Index::new("content_revision_entry_idx")
                .on("content_revision", ["tenant_id", "entry_id", "id"]),
        );
        // Xoá tài khoản: tìm các bản người đó lưu để bỏ dấu người lưu.
        plan.create_index(
            Index::new("content_revision_created_by_idx")
                .on("content_revision", ["tenant_id", "created_by"]),
        );
        helper_tables(plan, "content", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "content", HELPERS);
        plan.drop_table("content_revision");
    }
}
