//! SEO của chuyên mục / thẻ theo từng ngôn ngữ: bảng `content_term_seo`, tối đa một dòng mỗi (term, ngôn ngữ); chưa đặt thì
//! không có dòng. Không có bản nháp như `content_seo` của bài: chuyên mục / thẻ hiện ngay trên website. Bảng riêng, không
//! thêm cột vào `content_term_text`: sửa tên term thay cả dòng chữ của nó, SEO không được mất theo.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0026_term_seo"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_term_seo")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Id của term (`content_term.id`): cùng module, chỉ giữ ID như mọi bảng con của module này.
                .column(schema::uuid("term_id"))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("meta_title", 300))
                .column(schema::string_len("meta_description", 1000))
                // Đã kiểm và chuẩn hoá (chỉ ASCII nhìn thấy được), tối đa 2048 byte; rỗng: địa chỉ của chính term.
                .column(schema::string_len("canonical_url", 2048))
                .column(schema::boolean("noindex").default(false))
                // Id file của module `files` (core); chỉ giữ ID, không foreign key xuyên module.
                .column(schema::uuid_null("og_file_id"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Mỗi ngôn ngữ một dòng; cũng là index cho mọi lần đọc (theo term).
        plan.create_index(
            Index::unique("content_term_seo_locale_unique")
                .on("content_term_seo", ["tenant_id", "term_id", "locale"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_term_seo");
    }
}
