//! Mọi bảng của phần 1, và bảng phụ của kernel: event, hàng đợi job, giới hạn số lần thử mã.
//!
//! Các `CHECK` là chốt cuối khi có đường ghi nào đó sai: số tiền, số lượt không âm.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::search::{create_text_index, drop_text_index};

const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs, HelperTable::Throttle];

/// Bảng, theo thứ tự tạo: bảng con sau bảng cha (luật của tách / gộp khách).
const TABLES: [&str; 7] = [
    "promotions_program",
    "promotions_switch",
    "promotions_batch",
    "promotions_code",
    "promotions_order",
    "promotions_use",
    "promotions_settings",
];

/// (bảng, tên index, cột). Danh sách nào cũng có một index bắt đầu bằng các cột `=` rồi tới cột sắp.
const INDEXES: &[(&str, &str, &[&str])] = &[
    ("promotions_program", "promotions_program_list_idx", &["tenant_id", "id"]),
    // Danh sách và file xuất của cả khách, không lọc theo chương trình.
    ("promotions_batch", "promotions_batch_all_idx", &["tenant_id", "id"]),
    ("promotions_code", "promotions_code_all_idx", &["tenant_id", "id"]),
    ("promotions_use", "promotions_use_all_idx", &["tenant_id", "id"]),
    ("promotions_use", "promotions_use_unit_idx", &["tenant_id", "unit_id", "id"]),
    // Không duy nhất: sau khi tách, nút gốc mới còn giữ bản chép của các nút từng ở trên nó (`settings.rs`).
    ("promotions_settings", "promotions_settings_org_idx", &["tenant_id", "org_id"]),
    ("promotions_program", "promotions_program_org_idx", &["tenant_id", "org_id", "id"]),
    // Chương trình đang chạy ở một nơi bán, mỗi lần tính một giỏ.
    (
        "promotions_program",
        "promotions_program_live_idx",
        &["tenant_id", "status", "org_id", "ends_at"],
    ),
    ("promotions_program", "promotions_program_status_idx", &["tenant_id", "status", "id"]),
    ("promotions_program", "promotions_program_person_idx", &["tenant_id", "created_by"]),
    ("promotions_batch", "promotions_batch_list_idx", &["tenant_id", "program_id", "id"]),
    ("promotions_batch", "promotions_batch_status_idx", &["tenant_id", "status", "id"]),
    ("promotions_batch", "promotions_batch_person_idx", &["tenant_id", "created_by"]),
    ("promotions_code", "promotions_code_list_idx", &["tenant_id", "program_id", "id"]),
    ("promotions_code", "promotions_code_batch_idx", &["tenant_id", "batch_id", "id"]),
    ("promotions_code", "promotions_code_person_idx", &["tenant_id", "created_by"]),
    ("promotions_order", "promotions_order_org_idx", &["tenant_id", "org_id", "taken_at"]),
    ("promotions_order", "promotions_order_taken_idx", &["tenant_id", "taken_at"]),
    ("promotions_order", "promotions_order_status_idx", &["tenant_id", "status", "id"]),
    ("promotions_order", "promotions_order_customer_idx", &["tenant_id", "customer_id"]),
    ("promotions_order", "promotions_order_user_idx", &["tenant_id", "user_id"]),
    ("promotions_use", "promotions_use_list_idx", &["tenant_id", "program_id", "id"]),
    ("promotions_use", "promotions_use_status_idx", &["tenant_id", "status", "id"]),
    // Đếm lượt của một người mua.
    ("promotions_use", "promotions_use_customer_idx", &["tenant_id", "customer_id", "program_id"]),
    ("promotions_use", "promotions_use_user_idx", &["tenant_id", "user_id", "program_id"]),
    ("promotions_use", "promotions_use_code_idx", &["tenant_id", "code_id", "id"]),
];

const UNIQUE: &[(&str, &str, &[&str])] = &[
    ("promotions_switch", "promotions_switch_unique", &["tenant_id", "program_id", "unit_id"]),
    ("promotions_batch", "promotions_batch_key_unique", &["tenant_id", "program_id", "key"]),
    ("promotions_code", "promotions_code_unique", &["tenant_id", "code"]),
    ("promotions_use", "promotions_use_unique", &["tenant_id", "order_id", "program_id"]),
];

pub(crate) struct Base;

impl Migration for Base {
    fn name(&self) -> &'static str {
        "m0001_base"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(program());
        plan.create_table(switch());
        plan.create_table(batch());
        plan.create_table(code());
        plan.create_table(used_order());
        plan.create_table(one_use());
        plan.create_table(settings());
        for (table, name, columns) in UNIQUE {
            plan.create_index(Index::unique(*name).on(*table, columns.iter().copied()));
        }
        for (table, name, columns) in INDEXES {
            plan.create_index(Index::new(*name).on(*table, columns.iter().copied()));
        }
        create_text_index(plan, "promotions_program", "search_text");
        helper_tables(plan, "promotions", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "promotions", HELPERS);
        drop_text_index(plan, "promotions_program", "search_text");
        for table in TABLES.iter().rev() {
            plan.drop_table(table);
        }
    }
}

/// Số không bao giờ âm.
fn amount(name: &str) -> schema::Column {
    schema::big_integer(name).extra(format!("CHECK (\"{name}\" >= 0)"))
}

/// Ai lập và lúc nào.
fn made(table: Table) -> Table {
    table
        .column(schema::uuid_null("created_by"))
        .column(schema::string_len("created_by_kind", 16))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn table(name: &str) -> Table {
    Table::new(name).column(schema::pk_uuid("id")).column(schema::uuid("tenant_id"))
}

fn program() -> Table {
    made(
        table("promotions_program")
            .column(schema::uuid("org_id"))
            .column(schema::string_len("name", 200))
            .column(schema::string_len("title", 200))
            .column(schema::string_len_null("title_en", 200))
            .column(schema::text_null("terms"))
            .column(schema::text_null("terms_en"))
            .column(schema::string_len("kind", 24))
            .column(schema::integer_null("percent"))
            .column(schema::big_integer_null("amount_minor"))
            .column(schema::big_integer_null("cap_minor"))
            .column(schema::big_integer_null("buy_quantity"))
            .column(schema::big_integer_null("get_quantity"))
            .column(schema::big_integer_null("max_sets"))
            .column(schema::string_len_null("count_by", 16))
            .column(schema::text("tiers"))
            .column(schema::string_len("currency", 3))
            .column(schema::text("include"))
            .column(schema::text("exclude"))
            .column(schema::text("gifts"))
            .column(schema::text("group_ids"))
            .column(schema::boolean("first_order"))
            .column(amount("min_amount_minor"))
            .column(amount("min_quantity"))
            .column(schema::boolean("with_price_lists"))
            .column(schema::string_len("trigger", 16))
            .column(schema::boolean("listed"))
            .column(schema::integer("priority"))
            .column(schema::boolean("exclusive"))
            .column(schema::string_len_null("exclusion_group", 64))
            .column(schema::timestamp_with_time_zone("starts_at"))
            .column(schema::timestamp_with_time_zone("ends_at"))
            .column(schema::big_integer_null("max_uses"))
            .column(schema::big_integer_null("max_uses_per_buyer"))
            .column(schema::big_integer_null("budget_minor"))
            .column(amount("used_count"))
            .column(amount("used_minor"))
            .column(schema::string_len("status", 16))
            .column(schema::timestamp_with_time_zone_null("activated_at"))
            .column(schema::timestamp_with_time_zone_null("closed_at"))
            .column(schema::string_len("exemption", 32))
            .column(schema::string_len_null("exemption_reference", 300))
            .column(schema::date_null("notified_on"))
            .column(schema::string_len_null("notice_reference", 200))
            .column(schema::string_len_null("stop_reason", 32))
            .column(schema::integer("told"))
            .column(schema::text("search_text")),
    )
}

fn switch() -> Table {
    table("promotions_switch")
        .column(schema::uuid("program_id"))
        .column(schema::uuid("unit_id"))
        .column(schema::boolean("enabled"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn batch() -> Table {
    made(
        table("promotions_batch")
            .column(schema::uuid("program_id"))
            .column(schema::string_len("key", 100))
            .column(amount("wanted"))
            .column(amount("made"))
            .column(schema::string_len("prefix", 20))
            .column(schema::integer("length"))
            .column(amount("max_uses"))
            .column(schema::timestamp_with_time_zone_null("expires_at"))
            .column(schema::string_len("status", 16)),
    )
}

fn code() -> Table {
    made(
        table("promotions_code")
            .column(schema::uuid("program_id"))
            .column(schema::uuid_null("batch_id"))
            .column(schema::string_len("code", 64))
            .column(schema::big_integer_null("max_uses"))
            .column(schema::big_integer_null("max_uses_per_buyer"))
            .column(amount("used_count"))
            .column(schema::timestamp_with_time_zone_null("expires_at"))
            .column(schema::boolean("active"))
            .column(schema::string_len_null("note", 200)),
    )
}

fn used_order() -> Table {
    table("promotions_order")
        .column(schema::uuid("org_id"))
        .column(schema::uuid_null("customer_id"))
        .column(schema::uuid_null("user_id"))
        .column(schema::string_len("currency", 3))
        .column(amount("total_minor"))
        .column(amount("discount_minor"))
        .column(schema::string_len("status", 16))
        .column(schema::boolean("placed"))
        .column(schema::timestamp_with_time_zone_null("taken_at"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn one_use() -> Table {
    table("promotions_use")
        .column(schema::uuid("program_id"))
        .column(schema::uuid_null("code_id"))
        .column(schema::uuid("order_id"))
        .column(schema::uuid("unit_id"))
        .column(schema::uuid_null("customer_id"))
        .column(schema::uuid_null("user_id"))
        .column(schema::string_len("currency", 3))
        .column(amount("base_minor"))
        .column(amount("amount_minor"))
        .column(schema::boolean("on_shipping"))
        .column(schema::string_len("status", 16))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn settings() -> Table {
    table("promotions_settings")
        .column(schema::uuid("org_id"))
        .column(schema::uuid("home_id"))
        .column(schema::integer("level"))
        .column(schema::integer_null("max_percent"))
        .column(schema::integer_null("max_codes"))
        .column(schema::string_len_null("seller_name", 200))
        .column(schema::string_len_null("seller_address", 300))
        .column(schema::string_len_null("seller_phone", 32))
        .column(schema::string_len_null("area", 200))
        .column(schema::timestamp_with_time_zone("updated_at"))
}
