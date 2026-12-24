//! Phiên bản (C9) giữ cả nhãn AI của bản nháp (C15): `content_revision` thêm cột `ai_label` (`none`, `ai_assisted`,
//! `ai_generated`). Bản đã lưu trước migration này có `NULL`: không biết nhãn lúc đó, nên khôi phục bản như vậy giữ
//! nguyên nhãn hiện tại của mục.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0020_revision_ai_label"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("content_revision").add_column(schema::string_len_null("ai_label", 16)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_revision").drop_column("ai_label"));
    }
}
