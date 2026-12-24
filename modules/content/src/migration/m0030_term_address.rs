//! Địa chỉ công khai của chuyên mục / thẻ và tiền tố địa chỉ đổi được:
//! - `content_redirect.term_id`: chuyên mục / thẻ có địa chỉ cũ này, như `entry_id` với mục. Phạm vi (`scope`) có thêm
//!   `category` và `tag`; cột đã là chữ nên không đổi.
//! - `content_prefix`: các tiền tố website của một nút từng dùng, để đổi tiền tố thì địa chỉ cũ chuyển hướng
//!   (`prefix_history.rs`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0030_term_address"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_redirect").add_column(schema::uuid_null("term_id")));
        // Viết lại đích khi địa chỉ của chuyên mục đổi lần nữa; một ngôn ngữ một lần.
        plan.create_index(
            Index::new("content_redirect_term_idx")
                .on("content_redirect", ["tenant_id", "term_id", "locale"]),
        );
        plan.create_table(
            Table::new("content_prefix")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("scope", 16))
                .column(schema::string_len("prefix", 100))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // Một tiền tố một dòng; cũng là index của việc tra theo nút.
        plan.create_index(
            Index::unique("content_prefix_unique")
                .on("content_prefix", ["tenant_id", "org_id", "scope", "prefix"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_prefix");
        // Bản trước đọc phạm vi lạ như `site`: chuyển hướng `/<slug>` của chuyên mục sẽ thành của một địa chỉ khác hẳn.
        plan.sql("DELETE FROM content_redirect WHERE scope IN ('category', 'tag')");
        plan.drop_index("content_redirect_term_idx", "content_redirect");
        plan.alter_table(Alter::table("content_redirect").drop_column("term_id"));
    }
}
