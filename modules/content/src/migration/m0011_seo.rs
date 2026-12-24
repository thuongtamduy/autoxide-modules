//! SEO và ảnh đại diện của mục: bảng `content_seo`, mỗi mục tối đa hai dòng — bản nháp (`stage = draft`, biên tập
//! viên sửa) và bản đã đăng (`stage = published`, chép từ bản nháp lúc đăng, chỉ có khi mục đang đăng). Bảng riêng,
//! không thêm cột vào `content_entry` / `content_published`: SEO đọc / ghi qua endpoint riêng, và mục chưa đặt SEO thì
//! không có dòng nào (đọc ra giá trị mặc định).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_seo"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_seo")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Id của mục (`content_entry.id`): cùng module, nhưng chỉ giữ ID như mọi bảng con của module này.
                .column(schema::uuid("entry_id"))
                // `draft` hay `published`.
                .column(schema::string_len("stage", 16))
                .column(schema::string_len("meta_title", 300))
                .column(schema::string_len("meta_description", 1000))
                // Đã kiểm và chuẩn hoá (chỉ ASCII nhìn thấy được), tối đa 2048 byte; rỗng: địa chỉ của chính mục.
                .column(schema::string_len("canonical_url", 2048))
                .column(schema::boolean("noindex").default(false))
                // Id file của module `files` (core); chỉ giữ ID, không foreign key xuyên module.
                .column(schema::uuid_null("og_file_id"))
                .column(schema::uuid_null("featured_file_id"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một mục một bản nháp và một bản đã đăng; cũng là index cho mọi lần đọc (theo mục).
        plan.create_index(
            Index::unique("content_seo_entry_stage_unique")
                .on("content_seo", ["tenant_id", "entry_id", "stage"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_seo");
    }
}
