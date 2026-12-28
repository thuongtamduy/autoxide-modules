//! Chương trình khách hàng thường xuyên: quy tắc theo ngày, hội viên, sổ điểm, hạng.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_loyalty"
    }

    fn up(&self, plan: &mut Plan) {
        program(plan);
        members(plan);
        points(plan);
        orders(plan);
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "customers_tier_change",
            "customers_points_mark",
            "customers_points_fact",
            "customers_points_order",
            "customers_points_entry",
            "customers_points_bucket",
            "customers_member",
            "customers_loyalty_tier",
            "customers_loyalty_version",
            "customers_loyalty",
        ] {
            plan.drop_table(table);
        }
    }
}

fn program(plan: &mut Plan) {
    plan.create_table(
        Table::new("customers_loyalty")
            .column(schema::uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "id"]),
    );
    // Một khách thuê một chương trình: điểm của một người là một số dù mua ở chi nhánh nào.
    plan.create_index(
        Index::unique("customers_loyalty_tenant_unique").on("customers_loyalty", ["tenant_id"]),
    );
    plan.create_table(
        Table::new("customers_loyalty_version")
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
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("customers_loyalty_version_start_unique")
            .on("customers_loyalty_version", ["tenant_id", "program_id", "starts_on"]),
    );
    plan.create_table(
        Table::new("customers_loyalty_tier")
            .column(schema::uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("version_id"))
            .column(schema::uuid("tier_id"))
            .column(schema::integer("rank"))
            .column(schema::string_len("name", 100))
            .column(schema::string_len_null("name_en", 100))
            .column(schema::big_integer("threshold"))
            .column(schema::integer("earn_percent"))
            .column(schema::uuid_null("price_list_id"))
            .column(schema::text_null("benefits"))
            .column(schema::text_null("benefits_en"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("customers_loyalty_tier_rank_unique")
            .on("customers_loyalty_tier", ["tenant_id", "version_id", "rank"]),
    );
}

fn members(plan: &mut Plan) {
    plan.create_table(
        Table::new("customers_member")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("customer_id"))
            .column(schema::timestamp_with_time_zone("joined_at"))
            .column(schema::timestamp_with_time_zone("counts_from"))
            .column(schema::timestamp_with_time_zone("facts_at"))
            .column(schema::uuid("era"))
            .column(schema::string_len("joined_via", 16))
            .column(schema::timestamp_with_time_zone_null("left_at"))
            .column(schema::text_null("identity_number"))
            .column(schema::string_len_null("identity_end", 4))
            .column(schema::date_null("adult_on"))
            .column(schema::big_integer("points"))
            .column(schema::uuid_null("tier_id"))
            .column(schema::timestamp_with_time_zone_null("tier_since"))
            .column(schema::date_null("tier_until"))
            .column(schema::uuid_null("earned_tier"))
            .column(schema::date_null("earned_until"))
            .column(schema::uuid_null("given_tier"))
            .column(schema::date_null("given_until"))
            .column(schema::uuid_null("reviewed_version"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "customer_id"]),
    );
    plan.create_index(
        Index::new("customers_member_tier_idx")
            .on("customers_member", ["tenant_id", "tier_id", "customer_id"]),
    );
    plan.create_table(
        Table::new("customers_tier_change")
            .column(schema::uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("customer_id"))
            .column(schema::uuid_null("from_tier"))
            .column(schema::string_len_null("from_name", 100))
            .column(schema::uuid_null("to_tier"))
            .column(schema::string_len_null("to_name", 100))
            .column(schema::string_len("cause", 16))
            .column(schema::big_integer_null("measured"))
            .column(schema::date_null("until"))
            .column(schema::string_len_null("note", 500))
            .column(schema::uuid_null("created_by"))
            .column(schema::string_len("created_by_kind", 16))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("customers_tier_change_customer_idx")
            .on("customers_tier_change", ["tenant_id", "customer_id", "id"]),
    );
    plan.create_index(
        Index::new("customers_tier_change_author_idx")
            .on("customers_tier_change", ["tenant_id", "created_by"]),
    );
}

fn points(plan: &mut Plan) {
    plan.create_table(
        Table::new("customers_points_bucket")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("customer_id"))
            .column(schema::uuid("era"))
            .column(schema::big_integer("value_minor"))
            .column(schema::string_len("currency", 3))
            .column(schema::date("expires_on"))
            .column(schema::big_integer("points"))
            .column(schema::big_integer("credit_minor"))
            .primary_key([
                "tenant_id",
                "customer_id",
                "era",
                "value_minor",
                "currency",
                "expires_on",
            ]),
    );
    // Lượt hết hạn mỗi ngày, và báo trước cho khách.
    plan.create_index(
        Index::new("customers_points_bucket_expiry_idx")
            .on("customers_points_bucket", ["tenant_id", "expires_on", "customer_id"])
            .filter("points > 0"),
    );
    plan.create_table(
        Table::new("customers_points_entry")
            .column(schema::uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("customer_id"))
            .column(schema::string_len("kind", 16))
            .column(schema::big_integer("points"))
            .column(schema::uuid_null("order_id"))
            .column(schema::date_null("expires_on"))
            .column(schema::string_len_null("reason", 32))
            .column(schema::string_len_null("note", 500))
            .column(schema::string_len_null("request_key", 120))
            .column(schema::uuid_null("created_by"))
            .column(schema::string_len("created_by_kind", 16))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("customers_points_entry_customer_idx")
            .on("customers_points_entry", ["tenant_id", "customer_id", "id"]),
    );
    // `NULL` không trùng nhau trên cả hai database. Có `customer_id` trong khoá: hai khách thuê từng dùng cùng khoá thì gộp vẫn được.
    plan.create_index(
        Index::unique("customers_points_entry_key_unique")
            .on("customers_points_entry", ["tenant_id", "customer_id", "request_key"]),
    );
    plan.create_index(
        Index::new("customers_points_entry_author_idx")
            .on("customers_points_entry", ["tenant_id", "created_by"]),
    );
}

fn orders(plan: &mut Plan) {
    plan.create_table(
        Table::new("customers_points_order")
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
            .primary_key(["tenant_id", "id"]),
    );
    // Xét hạng: chi tiêu của một khách trong kỳ.
    plan.create_index(
        Index::new("customers_points_order_customer_idx")
            .on("customers_points_order", ["tenant_id", "customer_id", "counted_on"]),
    );
    // Báo cáo mười hai tháng gần nhất.
    plan.create_index(
        Index::new("customers_points_order_counted_idx")
            .on("customers_points_order", ["tenant_id", "currency", "counted_on"])
            .filter("counted_on IS NOT NULL"),
    );
    // Lượt đối soát với `orders`.
    plan.create_index(
        Index::new("customers_points_order_status_idx")
            .on("customers_points_order", ["tenant_id", "status", "id"]),
    );
    plan.create_table(
        Table::new("customers_points_fact")
            .column(schema::uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("customer_id"))
            .column(schema::uuid("line"))
            .column(schema::string_len("kind", 16))
            .column(schema::timestamp_with_time_zone("happened_at"))
            .column(schema::date("on_day"))
            .column(schema::uuid_null("order_id"))
            .column(schema::uuid_null("parent"))
            .column(schema::uuid_null("to_line"))
            .column(schema::uuid("era"))
            .column(schema::big_integer("value_minor"))
            .column(schema::string_len("currency", 3))
            .column(schema::date("expires_on"))
            .column(schema::big_integer("points"))
            .column(schema::big_integer("returned"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("customers_points_fact_order_idx")
            .on("customers_points_fact", ["tenant_id", "order_id", "id"]),
    );
    plan.create_index(
        Index::new("customers_points_fact_customer_idx")
            .on("customers_points_fact", ["tenant_id", "customer_id", "id"]),
    );
    // Xoá theo dòng cha: một đơn trả hàng gỡ các dòng con của nó.
    plan.create_index(
        Index::new("customers_points_fact_parent_idx")
            .on("customers_points_fact", ["tenant_id", "parent"])
            .filter("parent IS NOT NULL"),
    );
    // Điểm vừa quay về mấy hôm nay, để báo hạn của chúng.
    plan.create_index(
        Index::new("customers_points_fact_recent_idx")
            .on("customers_points_fact", ["tenant_id", "kind", "happened_at"]),
    );
    plan.create_table(
        Table::new("customers_points_mark")
            .column(schema::uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "id"]),
    );
}
