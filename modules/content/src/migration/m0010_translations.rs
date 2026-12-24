//! Bản dịch: `content_entry` thêm `translation_group_id` — các mục cùng nội dung ở ngôn ngữ khác nhau chung một giá
//! trị. Mỗi nhóm tối đa một mục mỗi ngôn ngữ (unique `(tenant_id, translation_group_id, locale)`, database chặn cả khi
//! hai request tới cùng lúc).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

/// Giá trị tạm cho dòng đã có lúc thêm cột (SQLite cần mặc định để thêm cột bắt buộc); câu `UPDATE` ngay sau thay bằng
/// id của chính mục. SQLite không bỏ được mặc định của cột nên nó ở lại: MỌI lệnh ghi mục (kể cả SQL tay, nâng cấp dữ
/// liệu sau này) phải đặt `translation_group_id`, nếu không các mục đó rơi chung vào nhóm toàn số 0.
const PLACEHOLDER: &str = "00000000-0000-0000-0000-000000000000";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_translations"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("content_entry")
                .add_column(schema::uuid("translation_group_id").default(PLACEHOLDER)),
        );
        // Mục đã có chưa là bản dịch của mục nào: mỗi mục một nhóm riêng, lấy chính id của nó (UUIDv7, duy nhất). Chép
        // cột sang cột cùng kiểu nên đúng dạng lưu UUID của cả SQLite lẫn PostgreSQL.
        plan.sql("UPDATE content_entry SET translation_group_id = id");
        plan.create_index(
            Index::unique("content_entry_translation_unique")
                .on("content_entry", ["tenant_id", "translation_group_id", "locale"]),
        );
        // Danh sách bản dịch của một nhóm, phân trang theo id.
        plan.create_index(
            Index::new("content_entry_translation_idx")
                .on("content_entry", ["tenant_id", "translation_group_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        // SQLite không bỏ được cột đang có index: bỏ index trước.
        plan.drop_index("content_entry_translation_idx", "content_entry");
        plan.drop_index("content_entry_translation_unique", "content_entry");
        plan.alter_table(Alter::table("content_entry").drop_column("translation_group_id"));
    }
}
