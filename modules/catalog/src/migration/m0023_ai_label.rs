//! Nhãn AI của chữ sản phẩm, danh mục theo từng ngôn ngữ, và ai đã tạo sản phẩm (quyền `_own`): `ai_label.rs`. Dòng có trước migration
//! này: `none`, không ai sở hữu.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0023_ai_label"
    }

    fn up(&self, plan: &mut Plan) {
        for table in ["catalog_product_text", "catalog_category_text"] {
            plan.alter_table(
                Alter::table(table).add_column(schema::string_len("ai_label", 16).default("none")),
            );
        }
        plan.alter_table(
            Alter::table("catalog_product_text")
                .add_column(schema::boolean("ai_reviewed").default(false)),
        );
        // Loại bên gọi lúc tạo (`user`, `agent`…) và khoá API đã tạo: `_own` chỉ cho đúng bên đó.
        for column in [
            schema::uuid_null("created_by"),
            schema::string_len("creator_kind", 16).default("unknown"),
            schema::uuid_null("creator_key_id"),
        ] {
            plan.alter_table(Alter::table("catalog_product").add_column(column));
        }
        // Xoá tài khoản, xuất dữ liệu của một người.
        plan.create_index(
            Index::new("catalog_product_created_by_idx")
                .on("catalog_product", ["tenant_id", "created_by"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("catalog_product_created_by_idx", "catalog_product");
        for column in ["creator_key_id", "creator_kind", "created_by"] {
            plan.alter_table(Alter::table("catalog_product").drop_column(column));
        }
        plan.alter_table(Alter::table("catalog_product_text").drop_column("ai_reviewed"));
        for table in ["catalog_category_text", "catalog_product_text"] {
            plan.alter_table(Alter::table(table).drop_column("ai_label"));
        }
    }
}
