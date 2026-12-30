//! Mỗi khách thuê đứng riêng: bỏ thứ chỉ để dữ liệu đi được từ khách thuê này sang khách thuê khác.
//!
//! - `customers_loyalty` (một dòng mỗi khách thuê) và `program_id` của các bộ quy tắc: một khách thuê chỉ có một chương trình, `tenant_id` là đủ.
//! - `unit_id` ở đơn của sổ điểm: chỉ để biết nút bán có còn ở khách thuê này.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const PROGRAM: &str = "customers_loyalty";
const VERSION: &str = "customers_loyalty_version";
const START_UNIQUE: &str = "customers_loyalty_version_start_unique";
const ORDER: &str = "customers_points_order";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_tenants_stand_alone"
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_index(START_UNIQUE, VERSION);
        // migration-safety: lõi 0.10 đòi dừng mọi máy chủ của bản trước khi nâng cấp, nên không bản cũ nào còn đọc cột này.
        plan.alter_table(Alter::table(VERSION).drop_column("program_id"));
        plan.create_index(Index::unique(START_UNIQUE).on(VERSION, ["tenant_id", "starts_on"]));
        // migration-safety: như trên.
        plan.drop_table(PROGRAM);
        // migration-safety: như trên.
        plan.alter_table(Alter::table(ORDER).drop_column("unit_id"));
    }

    // Mọi bộ quy tắc của một khách thuê về cùng một chương trình; ID của khách thuê làm ID của nó, cũng là ID của nút gốc.
    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(ORDER).add_column(schema::uuid_null("unit_id")));
        plan.sql(format!("UPDATE {ORDER} SET unit_id = tenant_id"));
        plan.rebuild_table(Rebuild::to(orders()));

        plan.create_table(
            Table::new(PROGRAM)
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("customers_loyalty_tenant_unique").on(PROGRAM, ["tenant_id"]),
        );
        plan.sql(format!(
            "INSERT INTO {PROGRAM} (id, tenant_id, created_at) \
             SELECT tenant_id, tenant_id, MIN(created_at) FROM {VERSION} GROUP BY tenant_id"
        ));
        plan.drop_index(START_UNIQUE, VERSION);
        plan.alter_table(Alter::table(VERSION).add_column(schema::uuid_null("program_id")));
        plan.sql(format!("UPDATE {VERSION} SET program_id = tenant_id"));
        plan.rebuild_table(Rebuild::to(versions()));
        plan.create_index(
            Index::unique(START_UNIQUE).on(VERSION, ["tenant_id", "program_id", "starts_on"]),
        );
    }
}

/// `customers_loyalty_version` của bản trước.
fn versions() -> Table {
    Table::new(VERSION)
        .column(schema::uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("program_id"))
        .column(schema::date("starts_on"))
        .column(schema::date("ends_on"))
        .column(schema::string_len("name", 200))
        .column(schema::string_len_null("name_en", 200))
        .column(schema::text("terms"))
        .column(schema::text_null("terms_en"))
        .column(schema::string_len("seller_name", 200))
        .column(schema::string_len("seller_address", 300))
        .column(schema::string_len("seller_phone", 32))
        .column(schema::string_len("area", 300))
        .column(schema::string_len("currency", 3))
        .column(schema::big_integer("earn_points"))
        .column(schema::big_integer("earn_per_minor"))
        .column(schema::big_integer("point_value_minor"))
        .column(schema::big_integer("min_redeem_points"))
        .column(schema::integer("max_redeem_percent"))
        .column(schema::integer_null("expiry_months"))
        .column(schema::string_len("tier_basis", 16))
        .column(schema::integer("tier_months"))
        .column(schema::integer("tier_keep_months"))
        .column(schema::text_null("worse_reason"))
        .column(schema::uuid_null("created_by"))
        .column(schema::string_len("created_by_kind", 16))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
        .primary_key(["tenant_id", "id"])
}

/// `customers_points_order` của bản trước.
fn orders() -> Table {
    Table::new(ORDER)
        .column(schema::uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("customer_id"))
        .column(schema::uuid("era"))
        .column(schema::uuid("line"))
        .column(schema::uuid("unit_id"))
        .column(schema::string_len("currency", 3))
        .column(schema::string_len("status", 16))
        .column(schema::boolean("placed"))
        .column(schema::big_integer("earn_points"))
        .column(schema::big_integer("earn_per_minor"))
        .column(schema::integer("earn_percent"))
        .column(schema::big_integer("point_value_minor"))
        .column(schema::integer_null("expiry_months"))
        .column(schema::text("excluded"))
        .column(schema::big_integer("spent"))
        .column(schema::big_integer("spent_minor"))
        .column(schema::big_integer("returned"))
        .column(schema::big_integer("returned_minor"))
        .column(schema::big_integer("counted_minor"))
        .column(schema::big_integer("earned"))
        .column(schema::timestamp_with_time_zone_null("earned_at"))
        .column(schema::date_null("earned_on"))
        .column(schema::date_null("counted_on"))
        .column(schema::date_null("expires_on"))
        .column(schema::timestamp_with_time_zone_null("seen_version"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
        .primary_key(["tenant_id", "id"])
}
