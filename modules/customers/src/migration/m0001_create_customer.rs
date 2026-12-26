//! Hồ sơ khách (`customers_customer`), ai giữ email / số điện thoại nào (`customers_contact`), hồ sơ đã gộp (`customers_merged`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::search::{create_text_index, drop_text_index};

pub(crate) struct Migration;

const HELPERS: [HelperTable; 2] = [HelperTable::Events, HelperTable::Jobs];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_customer"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("customers_customer")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid_null("user_id"))
                .column(schema::string_len("name", 200))
                .column(schema::string_len_null("email", 254))
                .column(schema::string_len_null("phone", 32))
                .column(schema::date_null("birth_date"))
                .column(schema::string_len_null("gender", 16))
                .column(schema::string_len_null("locale", 35))
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("group_id"))
                .column(schema::string_len("source", 16))
                .column(schema::string_len_null("source_note", 200))
                .column(schema::text("search_text"))
                .column(schema::timestamp_with_time_zone_null("duplicate_since"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .column(schema::timestamp_with_time_zone("profile_updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        // Một tài khoản một hồ sơ. `NULL` không trùng nhau trên cả hai database, nên khách vãng lai bao nhiêu cũng được.
        plan.create_index(
            Index::unique("customers_customer_user_unique")
                .on("customers_customer", ["tenant_id", "user_id"]),
        );
        for (name, columns) in [
            // Danh sách theo nút, theo trạng thái, theo nhóm (danh sách cả khách đi theo khoá chính).
            ("customers_customer_org_idx", ["tenant_id", "org_id", "id"].as_slice()),
            ("customers_customer_status_idx", &["tenant_id", "status", "id"]),
            ("customers_customer_group_idx", &["tenant_id", "group_id", "id"]),
            // Tìm theo đúng email / số; yêu cầu của người có dữ liệu.
            ("customers_customer_email_idx", &["tenant_id", "email", "id"]),
            ("customers_customer_phone_idx", &["tenant_id", "phone", "id"]),
            // Hồ sơ nghi trùng; khách mới.
            ("customers_customer_duplicate_idx", &["tenant_id", "duplicate_since", "org_id"]),
            ("customers_customer_created_idx", &["tenant_id", "created_at", "org_id"]),
        ] {
            plan.create_index(Index::new(name).on("customers_customer", columns.iter().copied()));
        }
        create_text_index(plan, "customers_customer", "search_text");

        plan.create_table(
            Table::new("customers_contact")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 8))
                .column(schema::string_len("value", 254))
                .column(schema::uuid("customer_id"))
                .column(schema::boolean("self_typed"))
                .primary_key(["tenant_id", "kind", "value"]),
        );
        plan.create_index(
            Index::new("customers_contact_customer_idx")
                .on("customers_contact", ["tenant_id", "customer_id", "kind"]),
        );

        plan.create_table(
            Table::new("customers_merged")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("customer_id"))
                .column(schema::timestamp_with_time_zone("merged_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("customers_merged_customer_idx")
                .on("customers_merged", ["tenant_id", "customer_id"]),
        );
        helper_tables(plan, "customers", &HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "customers", &HELPERS);
        plan.drop_table("customers_merged");
        plan.drop_table("customers_contact");
        drop_text_index(plan, "customers_customer", "search_text");
        plan.drop_table("customers_customer");
    }
}
