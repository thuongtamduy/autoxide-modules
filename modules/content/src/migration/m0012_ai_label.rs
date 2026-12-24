//! Nhãn nội dung do AI tạo và gửi duyệt (`ai_label.rs`, `review.rs`).
//!
//! - `content_entry_ai`: một dòng mỗi mục tạo từ migration này trở đi (mục cũ không có dòng = không nhãn, không biết
//!   khoá API người tạo). Giữ nhãn của bản nháp, người / khoá đã tạo mục (quyền `_own`) và yêu cầu duyệt đang chờ.
//! - `content_published` thêm `ai_label` và `ai_reviewed`: nhãn đi cùng bản đã đăng, endpoint công khai đọc thẳng
//!   (không thêm câu SQL). Bản đã đăng trước migration: `none`, chưa duyệt.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_ai_label"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_entry_ai")
                // Id của mục (`content_entry.id`), cũng là khoá chính: một mục một dòng. Cùng module, không foreign
                // key: xoá mục thì service xoá dòng này cùng transaction.
                .column(schema::pk_uuid("entry_id"))
                .column(schema::uuid("tenant_id"))
                // `none`, `ai_assisted` hay `ai_generated` (nhãn của bản nháp).
                .column(schema::string_len("label", 16))
                // Loại bên gọi lúc tạo (`user`, `agent`…) và khoá API đã tạo (nếu có): quyền `_own` chỉ cho đúng bên đó.
                .column(schema::string_len("creator_kind", 16))
                .column(schema::uuid_null("creator_key_id"))
                // Yêu cầu duyệt đang chờ: cờ cho index danh sách, lúc gửi và người gửi (ID; bỏ khi tài khoản bị xoá).
                .column(schema::boolean("review_pending").default(false))
                .column(schema::timestamp_with_time_zone_null("review_requested_at"))
                .column(schema::uuid_null("review_requested_by"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Danh sách mục chờ duyệt của khách, keyset theo id mục.
        plan.create_index(
            Index::new("content_entry_ai_review_idx")
                .on("content_entry_ai", ["tenant_id", "review_pending", "entry_id"]),
        );
        // Xoá tài khoản: tìm yêu cầu duyệt người đó gửi.
        plan.create_index(
            Index::new("content_entry_ai_requested_by_idx")
                .on("content_entry_ai", ["tenant_id", "review_requested_by"]),
        );
        // SQLite thêm từng cột một: hai lệnh riêng.
        plan.alter_table(
            Alter::table("content_published")
                .add_column(schema::string_len("ai_label", 16).default("none")),
        );
        plan.alter_table(
            Alter::table("content_published")
                .add_column(schema::boolean("ai_reviewed").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_published").drop_column("ai_reviewed"));
        plan.alter_table(Alter::table("content_published").drop_column("ai_label"));
        plan.drop_table("content_entry_ai");
    }
}
