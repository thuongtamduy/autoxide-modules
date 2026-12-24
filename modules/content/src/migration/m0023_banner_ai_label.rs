//! Nhãn AI của banner (`content_banner.ai_label`): banner hiện NGAY trên website như hồ sơ tác giả và chữ của chuyên mục /
//! thẻ (m0021), nên cùng luật nhãn. Banner có trước migration này: `none`.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0023_banner_ai_label"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("content_banner")
                .add_column(schema::string_len("ai_label", 16).default("none")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_banner").drop_column("ai_label"));
    }
}
