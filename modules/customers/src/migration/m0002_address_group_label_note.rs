//! Sổ địa chỉ, nhóm, nhãn, ghi chú nội bộ.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_address_group_label_note"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("customers_address")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("customer_id"))
                .column(schema::string_len("recipient_name", 200))
                .column(schema::string_len_null("recipient_phone", 32))
                .column(schema::string_len("country", 2))
                .column(schema::string_len("province_code", 16))
                .column(schema::string_len("province_name", 200))
                .column(schema::string_len("commune_code", 16))
                .column(schema::string_len("commune_name", 200))
                .column(schema::string_len("line", 300))
                .column(schema::boolean("default_shipping"))
                .column(schema::boolean("default_billing"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("customers_address_customer_idx")
                .on("customers_address", ["tenant_id", "customer_id", "id"]),
        );
        // Yêu cầu xem / xoá của người nhận, theo số điện thoại.
        plan.create_index(
            Index::new("customers_address_phone_idx")
                .on("customers_address", ["tenant_id", "recipient_phone"]),
        );

        plan.create_table(
            Table::new("customers_group")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 100))
                .column(schema::string("name_key"))
                .column(schema::text("description"))
                .column(schema::uuid_null("price_list_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_table(
            Table::new("customers_label")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 50))
                .column(schema::string("name_key"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        // Tên duy nhất trong một nút, và danh sách A → Z của nút; danh sách A → Z của cả khách.
        for (table, unique, list) in [
            ("customers_group", "customers_group_name_unique", "customers_group_name_idx"),
            ("customers_label", "customers_label_name_unique", "customers_label_name_idx"),
        ] {
            plan.create_index(Index::unique(unique).on(table, ["tenant_id", "org_id", "name_key"]));
            plan.create_index(Index::new(list).on(table, ["tenant_id", "name_key", "id"]));
        }

        plan.create_table(
            Table::new("customers_customer_label")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("customer_id"))
                .column(schema::uuid("label_id"))
                .primary_key(["tenant_id", "customer_id", "label_id"]),
        );
        plan.create_index(
            Index::new("customers_customer_label_label_idx")
                .on("customers_customer_label", ["tenant_id", "label_id", "customer_id"]),
        );

        plan.create_table(
            Table::new("customers_note")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("customer_id"))
                .column(schema::text("body"))
                .column(schema::uuid_null("author_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("customers_note_customer_idx")
                .on("customers_note", ["tenant_id", "customer_id", "id"]),
        );
        // Bỏ dấu người viết khi tài khoản của họ bị xoá.
        plan.create_index(
            Index::new("customers_note_author_idx")
                .on("customers_note", ["tenant_id", "author_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("customers_note");
        plan.drop_table("customers_customer_label");
        plan.drop_table("customers_label");
        plan.drop_table("customers_group");
        plan.drop_table("customers_address");
    }
}
