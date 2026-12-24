//! Quy tắc bán hàng (`rules.rs`): nhóm hàng theo luật gắn vào danh mục, quy tắc riêng của cửa hàng, lý do được miễn ghi nhãn của
//! từng sản phẩm, và hàng đang bán sắp hay đã bị ngừng bán vì không đạt (`readiness.rs`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_create_rule"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_category_group")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("category_id"))
                .column(schema::string_len("group_code", 60))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            // Không duy nhất: nút trên và nhánh cùng xếp một danh mục vào một nhóm thì sau khi tách, hai dòng cùng về một nút (`relocation.rs`). Người đọc
            // coi chúng là một; trùng ở cùng một nút thì khoá cây danh mục chặn (`rules/service.rs`).
            Index::new("catalog_category_group_category_idx")
                .on("catalog_category_group", ["tenant_id", "category_id", "org_id", "group_code"]),
        );
        plan.create_table(
            Table::new("catalog_rule")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid_null("category_id"))
                .column(schema::string_len("kind", 20))
                .column(schema::text("detail"))
                .column(schema::string_len("reason", 500))
                .column(schema::date("effective_from"))
                .column(schema::date_null("effective_to"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_table(
            Table::new("catalog_sale_issue")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("product_id"))
                .column(schema::string_len("state", 16))
                .column(schema::date("stop_on"))
                .column(schema::text("problems"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("catalog_sale_issue_product_unique")
                .on("catalog_sale_issue", ["tenant_id", "product_id"]),
        );
        for (name, table, columns) in [
            ("catalog_rule_org_idx", "catalog_rule", &["tenant_id", "org_id", "id"][..]),
            ("catalog_rule_category_idx", "catalog_rule", &["tenant_id", "category_id"]),
            ("catalog_sale_issue_list_idx", "catalog_sale_issue", &["tenant_id", "id"]),
            ("catalog_sale_issue_org_idx", "catalog_sale_issue", &["tenant_id", "org_id", "id"]),
        ] {
            plan.create_index(Index::new(name).on(table, columns.iter().copied()));
        }
        // Lý do được miễn ghi nhãn (`rules/pack/vn.json`, `exemptions`); NULL: không miễn.
        plan.alter_table(
            Alter::table("catalog_product")
                .add_column(schema::string_len_null("label_exemption", 40)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("catalog_product").drop_column("label_exemption"));
        plan.drop_table("catalog_sale_issue");
        plan.drop_table("catalog_rule");
        plan.drop_table("catalog_category_group");
    }
}
