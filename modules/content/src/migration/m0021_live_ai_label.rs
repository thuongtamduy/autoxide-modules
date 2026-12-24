//! Nhãn AI của thứ hiện NGAY trên website, không có bản nháp riêng: hồ sơ tác giả (`content_author`) và chữ của chuyên
//! mục / thẻ trong từng ngôn ngữ (`content_term_text`). Cùng giá trị với nhãn của mục (`none`, `ai_assisted`,
//! `ai_generated`; `ai_label.rs`). Dòng có trước migration này: `none`, như bản đã đăng trước m0012.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLES: [&str; 2] = ["content_author", "content_term_text"];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0021_live_ai_label"
    }

    fn up(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.alter_table(
                Alter::table(table).add_column(schema::string_len("ai_label", 16).default("none")),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES.iter().rev() {
            plan.alter_table(Alter::table(*table).drop_column("ai_label"));
        }
    }
}
