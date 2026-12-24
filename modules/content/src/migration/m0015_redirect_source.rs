//! Chuyển hướng tự động (C6): `content_redirect` thêm `source` (`manual` làm tay / `auto` máy chủ tự ghi khi địa chỉ
//! đã đăng đổi hay thôi đăng), `scope` (`site`: địa chỉ của website — chuyển hướng tay và địa chỉ của trang; `post`:
//! địa chỉ của bài viết `/<slug>`, website đặt dưới tiền tố bài viết của nó) và `entry_id` (mục của chuyển hướng tự
//! động). Nguồn duy nhất theo (khách, ngôn ngữ, phạm vi): bài viết `/a` và trang `/a` là hai địa chỉ khác nhau.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_redirect_source"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chạy một thao tác mỗi câu `ALTER TABLE`: mỗi cột một `Alter`. Chuyển hướng đã có đều làm tay, của
        // website: giá trị mặc định là đúng giá trị của chúng.
        plan.alter_table(
            Alter::table("content_redirect")
                .add_column(schema::string_len("source", 16).default("manual")),
        );
        plan.alter_table(
            Alter::table("content_redirect")
                .add_column(schema::string_len("scope", 16).default("site")),
        );
        plan.alter_table(
            Alter::table("content_redirect").add_column(schema::uuid_null("entry_id")),
        );
        // Khoá nguồn thêm phạm vi; index đi ngược chuỗi cũng thêm phạm vi (chuỗi chỉ đi trong một phạm vi).
        plan.drop_index("content_redirect_from_unique", "content_redirect");
        plan.create_index(
            Index::unique("content_redirect_scope_from_unique")
                .on("content_redirect", ["tenant_id", "locale", "scope", "from_path"]),
        );
        plan.drop_index("content_redirect_to_idx", "content_redirect");
        plan.create_index(
            Index::new("content_redirect_scope_to_idx")
                .on("content_redirect", ["tenant_id", "locale", "scope", "to_path"]),
        );
        // Chuyển hướng tự động của một mục (viết lại đích khi địa chỉ của mục đổi lần nữa).
        plan.create_index(
            Index::new("content_redirect_entry_idx")
                .on("content_redirect", ["tenant_id", "entry_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        // Bản trước không có phạm vi `post`: bỏ các chuyển hướng đó trước khi dựng lại khoá nguồn cũ (không thì hai
        // dòng `/a` của hai phạm vi trùng khoá). Chuyển hướng tự động của trang ở lại như chuyển hướng tay.
        plan.sql("DELETE FROM content_redirect WHERE scope = 'post'");
        plan.drop_index("content_redirect_entry_idx", "content_redirect");
        plan.drop_index("content_redirect_scope_to_idx", "content_redirect");
        plan.drop_index("content_redirect_scope_from_unique", "content_redirect");
        // SQLite không bỏ được cột đang có index: bỏ index trước (ở trên), rồi cột.
        for column in ["entry_id", "scope", "source"] {
            plan.alter_table(Alter::table("content_redirect").drop_column(column));
        }
        plan.create_index(
            Index::unique("content_redirect_from_unique")
                .on("content_redirect", ["tenant_id", "locale", "from_path"]),
        );
        plan.create_index(
            Index::new("content_redirect_to_idx")
                .on("content_redirect", ["tenant_id", "locale", "to_path"]),
        );
    }
}
