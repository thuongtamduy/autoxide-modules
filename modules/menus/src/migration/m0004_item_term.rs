//! Mục trỏ tới chuyên mục / thẻ của `content`: `term_id` (chỉ giữ ID, không foreign key xuyên module) và
//! `auto_children` (số chuyên mục con tự liệt kê ở endpoint công khai, 1–50; rỗng là tắt). Cả hai cột cho phép
//! rỗng: mục cũ giữ nguyên.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_item_term"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chạy một thao tác mỗi câu `ALTER TABLE`: mỗi cột một `Alter`.
        for column in [schema::uuid_null("term_id"), schema::integer_null("auto_children")] {
            plan.alter_table(Alter::table("menus_item").add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["auto_children", "term_id"] {
            plan.alter_table(Alter::table("menus_item").drop_column(column));
        }
    }
}
