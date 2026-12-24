//! Địa chỉ cũ của sản phẩm, danh mục, thương hiệu:
//! - `catalog_redirect`: slug cũ của một thứ, trỏ tới ID của nó chứ không tới một địa chỉ (`seo/former.rs`);
//! - `catalog_prefix`: các tiền tố website của một nút từng dùng (`seo/prefixes.rs`), như `content_prefix`.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_address"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_redirect")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                // `product`, `category` hay `brand`.
                .column(schema::string_len("kind", 16))
                // Rỗng với thương hiệu: tên riêng, một slug cho mọi ngôn ngữ.
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("slug", 200))
                .column(schema::uuid("target_id"))
                .column(schema::boolean("gone"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // Mỗi website một dòng cho một địa chỉ: `org_id` đứng cuối để tra công khai (nhiều nút) đi đúng index này.
        plan.create_index(
            Index::unique("catalog_redirect_slug_unique")
                .on("catalog_redirect", ["tenant_id", "kind", "locale", "slug", "org_id"]),
        );
        plan.create_index(
            Index::new("catalog_redirect_target_idx")
                .on("catalog_redirect", ["tenant_id", "target_id", "locale"]),
        );
        plan.create_table(
            Table::new("catalog_prefix")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("prefix", 100))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("catalog_prefix_unique")
                .on("catalog_prefix", ["tenant_id", "org_id", "kind", "prefix"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_prefix");
        plan.drop_table("catalog_redirect");
    }
}
