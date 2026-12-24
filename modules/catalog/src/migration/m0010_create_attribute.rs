//! Định nghĩa thuộc tính (`catalog_attribute`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_create_attribute"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_attribute")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("code", 30))
                .column(schema::string_len("kind", 16))
                .column(schema::text("names"))
                .column(schema::text("units"))
                .column(schema::text("choices"))
                .column(schema::boolean("filterable"))
                .column(schema::boolean("visible"))
                .column(schema::integer("sort_order"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        // Mã duy nhất trong một NÚT, không phải cả khách: gộp hai khách cùng khai `xuat-xu` thì hai định nghĩa ở hai nút, không đụng
        // nhau (mã không đổi được nên "đổi ở một bên trước" không làm được).
        plan.create_index(
            Index::unique("catalog_attribute_code_unique")
                .on("catalog_attribute", ["tenant_id", "org_id", "code"]),
        );
        // Danh sách theo thứ tự hiển thị: cả khách, theo phạm vi nút.
        for (name, columns) in [
            ("catalog_attribute_list_idx", &["tenant_id", "sort_order", "id"][..]),
            ("catalog_attribute_org_idx", &["tenant_id", "org_id", "sort_order", "id"]),
        ] {
            plan.create_index(Index::new(name).on("catalog_attribute", columns.iter().copied()));
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_attribute");
    }
}
