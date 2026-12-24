//! Ảnh riêng cho màn nhỏ của banner (`content_banner.mobile_image_file_id`), tuỳ chọn. Banner có trước: không có, dùng ảnh chính.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0027_banner_mobile_image"
    }

    fn up(&self, plan: &mut Plan) {
        // Id file của module `files` (core); chỉ giữ ID, không foreign key xuyên module.
        plan.alter_table(
            Alter::table("content_banner").add_column(schema::uuid_null("mobile_image_file_id")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_banner").drop_column("mobile_image_file_id"));
    }
}
