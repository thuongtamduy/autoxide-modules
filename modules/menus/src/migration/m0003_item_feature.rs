//! Ô nổi bật của mục menu: `feature_title`, `feature_summary`, `feature_url`, `feature_file_id` (ID file của core,
//! không foreign key). Toàn cột cho phép rỗng: mục cũ giữ nguyên. Ô có khi `feature_title` có.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_item_feature"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chạy một thao tác mỗi câu `ALTER TABLE`: mỗi cột một `Alter`.
        for column in [
            schema::string_len_null("feature_title", 100),
            schema::string_len_null("feature_summary", 300),
            schema::string_len_null("feature_url", 2048),
            schema::uuid_null("feature_file_id"),
        ] {
            plan.alter_table(Alter::table("menus_item").add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["feature_file_id", "feature_url", "feature_summary", "feature_title"] {
            plan.alter_table(Alter::table("menus_item").drop_column(column));
        }
    }
}
