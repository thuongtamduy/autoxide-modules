//! Cách vẽ của mục menu: `icon`, `highlight`, và badge (`badge_text`, `badge_tone`, `badge_from`, `badge_until`).
//! Toàn cột cho phép rỗng: mục cũ giữ nguyên, không cần điền lại. Mục nhóm (không `url`, không `entry_id`) không cần
//! cột riêng.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_item_look"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chạy một thao tác mỗi câu `ALTER TABLE`: mỗi cột một `Alter`.
        for column in [
            schema::string_len_null("icon", 32),
            schema::string_len_null("highlight", 16),
            schema::string_len_null("badge_text", 40),
            schema::string_len_null("badge_tone", 16),
            schema::timestamp_with_time_zone_null("badge_from"),
            schema::timestamp_with_time_zone_null("badge_until"),
        ] {
            plan.alter_table(Alter::table("menus_item").add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["badge_until", "badge_from", "badge_tone", "badge_text", "highlight", "icon"]
        {
            plan.alter_table(Alter::table("menus_item").drop_column(column));
        }
    }
}
