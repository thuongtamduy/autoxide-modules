//! Danh mục (`catalog_category`, `catalog_category_text`) và bảng phụ của kernel: event, hàng đợi job (dọn thùng rác).
//!
//! Khoá chính (khách, id) ở mọi bảng mà tách khách CHÉP dòng (`relocation.rs`: danh mục, thương hiệu, thuộc tính, quy tắc, từ đồng nghĩa): hai
//! nhánh dùng chung một danh mục mà tách vào cùng một database thì hai khách mới cùng giữ một `id`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_category"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_category")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid_null("parent_id"))
                .column(schema::integer("sort_order"))
                .column(schema::boolean("visible"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        // Danh sách theo thứ tự hiển thị: cả khách, theo phạm vi nút, con của một danh mục.
        for (name, columns) in [
            ("catalog_category_list_idx", &["tenant_id", "sort_order", "id"][..]),
            ("catalog_category_org_idx", &["tenant_id", "org_id", "sort_order", "id"]),
            ("catalog_category_parent_idx", &["tenant_id", "parent_id", "sort_order", "id"]),
        ] {
            plan.create_index(Index::new(name).on("catalog_category", columns.iter().copied()));
        }
        plan.create_table(
            Table::new("catalog_category_text")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("category_id"))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("slug", 200))
                .column(schema::string_len("description", 2000))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("catalog_category_text_slug_unique")
                .on("catalog_category_text", ["tenant_id", "locale", "slug"]),
        );
        plan.create_index(
            Index::unique("catalog_category_text_locale_unique")
                .on("catalog_category_text", ["tenant_id", "category_id", "locale"]),
        );
        helper_tables(plan, "catalog", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "catalog", HELPERS);
        plan.drop_table("catalog_category_text");
        plan.drop_table("catalog_category");
    }
}
