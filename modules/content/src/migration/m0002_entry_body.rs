//! Thân bài của mục: `body` (JSON ProseMirror / Tiptap lưu dạng chữ), `word_count`, `reading_time_minutes`.
//!
//! JSON lưu trong cột `text`, không `jsonb`: cùng một kiểu trên SQLite và PostgreSQL, và module không truy vấn vào bên
//! trong thân bài. Mục đã có nhận thân bài trống qua giá trị mặc định của cột.

use autoxide_kernel::migration::prelude::*;

/// Thân bài trống, như `body::empty()` viết gọn.
const EMPTY_BODY: &str = r#"{"content":[],"type":"doc"}"#;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_entry_body"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chạy một thao tác mỗi câu `ALTER TABLE`: mỗi cột một `Alter`.
        plan.alter_table(
            Alter::table("content_entry").add_column(schema::text("body").default(EMPTY_BODY)),
        );
        plan.alter_table(
            Alter::table("content_entry").add_column(schema::integer("word_count").default(0)),
        );
        plan.alter_table(
            Alter::table("content_entry")
                .add_column(schema::integer("reading_time_minutes").default(0)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["reading_time_minutes", "word_count", "body"] {
            plan.alter_table(Alter::table("content_entry").drop_column(column));
        }
    }
}
