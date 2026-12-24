//! Phiên bản (C9) giữ cả SEO nháp (C13): `content_revision` thêm cột `seo` (JSON của các trường SEO nháp lúc lưu).
//! Bản đã lưu trước migration này có `NULL`: không biết SEO lúc đó, nên khôi phục bản như vậy giữ nguyên SEO hiện tại.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0018_revision_seo"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_revision").add_column(schema::text_null("seo")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_revision").drop_column("seo"));
    }
}
