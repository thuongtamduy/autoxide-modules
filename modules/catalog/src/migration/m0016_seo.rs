//! SEO theo ngôn ngữ của sản phẩm và danh mục (nằm ngay trên dòng chữ: cùng ngôn ngữ, cùng phiên bản), chữ mô tả ảnh, ảnh danh mục,
//! logo thương hiệu.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TEXTS: [&str; 2] = ["catalog_product_text", "catalog_category_text"];
const SEO: [&str; 4] = ["meta_title", "meta_description", "canonical_url", "noindex"];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0016_seo"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite thêm từng cột một.
        for table in TEXTS {
            for column in [
                schema::string_len("meta_title", 300).default(""),
                schema::string_len("meta_description", 1000).default(""),
                schema::string_len("canonical_url", 2048).default(""),
                schema::boolean("noindex").default(false),
            ] {
                plan.alter_table(Alter::table(table).add_column(column));
            }
        }
        plan.alter_table(
            Alter::table("catalog_category_text")
                .add_column(schema::string_len("image_alt", 300).default("")),
        );
        plan.alter_table(
            Alter::table("catalog_category").add_column(schema::uuid_null("image_file_id")),
        );
        plan.alter_table(
            Alter::table("catalog_brand").add_column(schema::uuid_null("logo_file_id")),
        );
        // JSON ngôn ngữ → chữ: luôn đọc / ghi nguyên khối cùng ảnh.
        plan.alter_table(
            Alter::table("catalog_product_image").add_column(schema::text("alts").default("{}")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("catalog_product_image").drop_column("alts"));
        plan.alter_table(Alter::table("catalog_brand").drop_column("logo_file_id"));
        plan.alter_table(Alter::table("catalog_category").drop_column("image_file_id"));
        plan.alter_table(Alter::table("catalog_category_text").drop_column("image_alt"));
        for table in TEXTS {
            for column in SEO.iter().rev() {
                plan.alter_table(Alter::table(table).drop_column(*column));
            }
        }
    }
}
