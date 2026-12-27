//! Mọi bảng của phần 1, và bảng phụ của kernel: event, hàng đợi job, giới hạn số lần.
//!
//! Vùng giao có khoá chính (khách, id) vì tách khách CHÉP vùng của nút trên mà bảng phí của nhánh đang dùng (`relocation.rs`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs, HelperTable::Throttle];

/// Bảng, theo thứ tự tạo: bảng con sau bảng cha (luật của tách / gộp khách).
const TABLES: [&str; 12] = [
    "shipping_service",
    "shipping_switch",
    "shipping_zone",
    "shipping_account",
    "shipping_tariff",
    "shipping_rate",
    "shipping_sender",
    "shipping_parcel",
    "shipping_parcel_line",
    "shipping_history",
    "shipping_update",
    "shipping_cash",
];

/// (bảng, tên index, cột). Danh sách nào cũng có một index bắt đầu bằng các cột `=` rồi tới cột sắp.
const INDEXES: &[(&str, &str, &[&str])] = &[
    ("shipping_service", "shipping_service_list_idx", &["tenant_id", "position", "id"]),
    ("shipping_service", "shipping_service_org_idx", &["tenant_id", "org_id", "position", "id"]),
    ("shipping_zone", "shipping_zone_list_idx", &["tenant_id", "id"]),
    ("shipping_zone", "shipping_zone_org_idx", &["tenant_id", "org_id", "id"]),
    ("shipping_tariff", "shipping_tariff_list_idx", &["tenant_id", "service_id", "id"]),
    ("shipping_rate", "shipping_rate_list_idx", &["tenant_id", "tariff_id", "position"]),
    ("shipping_rate", "shipping_rate_zone_idx", &["tenant_id", "zone_id"]),
    ("shipping_parcel", "shipping_parcel_list_idx", &["tenant_id", "id"]),
    ("shipping_parcel", "shipping_parcel_org_idx", &["tenant_id", "org_id", "id"]),
    ("shipping_parcel", "shipping_parcel_status_idx", &["tenant_id", "status", "id"]),
    ("shipping_parcel", "shipping_parcel_org_status_idx", &["tenant_id", "org_id", "status", "id"]),
    ("shipping_parcel", "shipping_parcel_booking_idx", &["tenant_id", "booking", "booking_at"]),
    ("shipping_parcel", "shipping_parcel_carrier_idx", &["tenant_id", "carrier", "id"]),
    ("shipping_parcel", "shipping_parcel_tracking_idx", &["tenant_id", "tracking_key", "id"]),
    ("shipping_parcel", "shipping_parcel_number_idx", &["tenant_id", "order_number", "id"]),
    ("shipping_parcel", "shipping_parcel_created_idx", &["tenant_id", "created_at"]),
    ("shipping_parcel", "shipping_parcel_person_idx", &["tenant_id", "created_by"]),
    ("shipping_parcel_line", "shipping_parcel_line_idx", &["tenant_id", "parcel_id", "position"]),
    ("shipping_history", "shipping_history_list_idx", &["tenant_id", "parcel_id", "id"]),
    ("shipping_history", "shipping_history_person_idx", &["tenant_id", "created_by"]),
    ("shipping_tariff", "shipping_tariff_person_idx", &["tenant_id", "created_by"]),
    ("shipping_update", "shipping_update_list_idx", &["tenant_id", "id"]),
    ("shipping_update", "shipping_update_state_idx", &["tenant_id", "state", "id"]),
    ("shipping_update", "shipping_update_org_idx", &["tenant_id", "org_id", "id"]),
    ("shipping_update", "shipping_update_parcel_idx", &["tenant_id", "parcel_id", "id"]),
    ("shipping_update", "shipping_update_event_idx", &["tenant_id", "event_key"]),
    ("shipping_update", "shipping_update_done_idx", &["tenant_id", "done_at"]),
    ("shipping_update", "shipping_update_tracking_idx", &["tenant_id", "tracking_key", "id"]),
    ("shipping_cash", "shipping_cash_list_idx", &["tenant_id", "id"]),
    ("shipping_cash", "shipping_cash_org_idx", &["tenant_id", "org_id", "id"]),
    ("shipping_cash", "shipping_cash_state_idx", &["tenant_id", "state", "id"]),
];

const UNIQUE: &[(&str, &str, &[&str])] = &[
    ("shipping_switch", "shipping_switch_unique", &["tenant_id", "service_id", "org_id"]),
    ("shipping_sender", "shipping_sender_unique", &["tenant_id", "org_id"]),
    ("shipping_account", "shipping_account_unique", &["tenant_id", "home"]),
    ("shipping_tariff", "shipping_tariff_unique", &["tenant_id", "service_id", "starts_at"]),
    ("shipping_parcel", "shipping_parcel_unique", &["tenant_id", "order_id", "position"]),
    ("shipping_cash", "shipping_cash_unique", &["tenant_id", "parcel_id"]),
    (
        "shipping_update",
        "shipping_update_unique",
        &["tenant_id", "space", "issuer", "source", "event_key", "tracking_key"],
    ),
];

pub(crate) struct Base;

impl Migration for Base {
    fn name(&self) -> &'static str {
        "m0001_base"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(service());
        plan.create_table(switch());
        plan.create_table(zone());
        plan.create_table(account());
        plan.create_table(tariff());
        plan.create_table(rate());
        plan.create_table(sender());
        plan.create_table(parcel());
        plan.create_table(parcel_line());
        plan.create_table(history());
        plan.create_table(update());
        plan.create_table(cash());
        for (table, name, columns) in UNIQUE {
            plan.create_index(Index::unique(*name).on(*table, columns.iter().copied()));
        }
        // Mã vận đơn HÃNG trả là duy nhất trong tài khoản của một khách ở hãng đó. Mã người gõ thì không vào đây (`parcels::code_free`): gõ nhầm không được chiếm chỗ của mã thật, hay chặn một
        // lượt gộp.
        plan.create_index(
            Index::unique("shipping_parcel_booking_unique")
                .on("shipping_parcel", ["tenant_id", "booked_in", "carrier", "tracking_key"])
                .filter("code_given"),
        );
        for (table, name, columns) in INDEXES {
            plan.create_index(Index::new(*name).on(*table, columns.iter().copied()));
        }
        // Việc còn dở, việc cần người xem: chỉ vài dòng trong cả bảng.
        for (table, name, columns, filter) in [
            (
                "shipping_parcel",
                "shipping_parcel_doing_idx",
                &["tenant_id", "doing_at"][..],
                "doing_at IS NOT NULL",
            ),
            (
                "shipping_parcel",
                "shipping_parcel_problem_idx",
                &["tenant_id", "org_id", "id"],
                "problem IS NOT NULL",
            ),
            (
                "shipping_parcel",
                "shipping_parcel_unsettled_idx",
                &["tenant_id", "org_id", "id"],
                "status IN ('returned', 'lost') AND NOT settled",
            ),
            // Lượt đầu ngày đi hết kiện đang mở, rồi kiện đã đóng mà còn vướng.
            (
                "shipping_parcel",
                "shipping_parcel_open_idx",
                &["tenant_id", "id"],
                "closed_at IS NULL",
            ),
            (
                "shipping_parcel",
                "shipping_parcel_vexed_idx",
                &["tenant_id", "id"],
                "problem IS NOT NULL",
            ),
            (
                "shipping_parcel",
                "shipping_parcel_words_idx",
                &["tenant_id", "closed_at"],
                "closed_at IS NOT NULL AND cleaned_at IS NULL",
            ),
            (
                "shipping_parcel",
                "shipping_parcel_late_idx",
                &["tenant_id", "expected_to"],
                "closed_at IS NULL AND expected_to IS NOT NULL",
            ),
            ("shipping_cash", "shipping_cash_odd_idx", &["tenant_id", "org_id", "id"], "odd"),
        ] {
            let index = Index::new(name).on(table, columns.iter().copied());
            plan.create_index(index.filter(filter));
        }
        helper_tables(plan, "shipping", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "shipping", HELPERS);
        for table in TABLES.iter().rev() {
            plan.drop_table(table);
        }
    }
}

/// Số tiền, khối lượng: không bao giờ âm.
fn amount(name: &str) -> schema::Column {
    schema::big_integer(name).extra(format!("CHECK (\"{name}\" >= 0)"))
}

/// Như [`amount`], có thể để trống: `CHECK` coi `NULL` là đạt.
fn amount_null(name: &str) -> schema::Column {
    schema::big_integer_null(name).extra(format!("CHECK (\"{name}\" >= 0)"))
}

/// Bước cân nặng: chia cho nó, nên không bao giờ là 0.
fn step_null(name: &str) -> schema::Column {
    schema::big_integer_null(name).extra(format!("CHECK (\"{name}\" > 0)"))
}

fn table(name: &str) -> Table {
    Table::new(name).column(schema::pk_uuid("id")).column(schema::uuid("tenant_id"))
}

fn at(name: &str) -> schema::Column {
    schema::timestamp_with_time_zone(name)
}

fn at_null(name: &str) -> schema::Column {
    schema::timestamp_with_time_zone_null(name)
}

/// Ai lập và lúc nào.
fn made(table: Table) -> Table {
    table
        .column(schema::uuid_null("created_by"))
        .column(schema::string_len("created_by_kind", 16))
        .column(at("created_at"))
}

fn service() -> Table {
    table("shipping_service")
        .column(schema::uuid("org_id"))
        .column(schema::string_len("kind", 16))
        .column(schema::string_len("name", 200))
        .column(schema::string_len_null("description", 2000))
        .column(schema::string_len("inspection", 16))
        .column(schema::string_len_null("carrier", 32))
        .column(schema::string_len_null("carrier_service", 100))
        .column(schema::boolean("live_fee"))
        .column(amount_null("max_weight_grams"))
        .column(schema::integer_null("max_length_mm"))
        .column(amount_null("max_goods_minor"))
        .column(schema::boolean("active"))
        .column(schema::integer("position"))
        .column(at("created_at"))
        .column(at("updated_at"))
}

fn switch() -> Table {
    table("shipping_switch")
        .column(schema::uuid("org_id"))
        .column(schema::uuid("service_id"))
        .column(schema::boolean("active"))
        .column(at("updated_at"))
}

fn zone() -> Table {
    Table::new("shipping_zone")
        .column(schema::uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::string_len("name", 200))
        .column(schema::text("areas"))
        .column(at("created_at"))
        .column(at("updated_at"))
        .primary_key(["tenant_id", "id"])
}

fn account() -> Table {
    table("shipping_account")
        .column(schema::uuid("org_id"))
        .column(schema::uuid("home"))
        .column(at("created_at"))
}

fn tariff() -> Table {
    made(
        table("shipping_tariff")
            .column(schema::uuid("org_id"))
            .column(schema::uuid("service_id"))
            .column(at("starts_at"))
            .column(schema::string_len("currency", 3))
            .column(schema::integer_null("volume_divisor"))
            .column(schema::string_len_null("note", 500)),
    )
}

fn rate() -> Table {
    table("shipping_rate")
        .column(schema::uuid("tariff_id"))
        .column(schema::integer("position"))
        .column(schema::uuid_null("zone_id"))
        .column(amount("from_goods_minor"))
        .column(amount_null("up_to_grams"))
        .column(amount("fee_minor"))
        .column(amount("base_grams"))
        .column(step_null("step_grams"))
        .column(amount("step_fee_minor"))
        .column(amount_null("free_from_minor"))
        .column(schema::integer_null("min_days"))
        .column(schema::integer_null("max_days"))
}

fn sender() -> Table {
    table("shipping_sender")
        .column(schema::uuid("org_id"))
        .column(schema::string_len("name", 200))
        .column(schema::string_len("phone", 32))
        .column(schema::string_len("country", 2))
        .column(schema::string_len("province_code", 16))
        .column(schema::string_len("province_name", 200))
        .column(schema::string_len("commune_code", 16))
        .column(schema::string_len("commune_name", 200))
        .column(schema::string_len("line", 300))
        .column(at("updated_at"))
}

fn parcel() -> Table {
    let table = table("shipping_parcel")
        .column(schema::uuid("org_id"))
        .column(schema::uuid("order_id"))
        .column(schema::integer("position"))
        .column(schema::string_len("number", 60))
        .column(schema::string_len("order_number", 40))
        .column(schema::string_len("kind", 16))
        .column(schema::uuid_null("service_id"))
        .column(schema::string_len("service_name", 200))
        .column(schema::string_len_null("carrier", 32))
        .column(schema::string_len_null("carrier_service", 100))
        .column(schema::string_len_null("carrier_name", 100))
        .column(schema::string_len_null("tracking_code", 100))
        .column(schema::string_len_null("tracking_key", 100))
        .column(schema::string_len("booking", 16))
        .column(schema::uuid_null("booked_in"))
        .column(schema::string_len_null("booked_ref", 100))
        .column(schema::boolean("code_given"))
        .column(schema::boolean("code_lost"))
        .column(at("booking_at"))
        .column(schema::string_len("status", 16))
        .column(at("status_at"))
        .column(schema::string_len_null("reason", 32))
        .column(amount("attempts"))
        .column(schema::boolean("settled"))
        .column(schema::text_null("doing"))
        .column(schema::uuid_null("doing_by"))
        .column(schema::string_len_null("doing_by_kind", 16))
        .column(at_null("doing_at"))
        .column(schema::string_len_null("problem", 100))
        .column(at_null("problem_at"))
        .column(amount("weight_grams"))
        .column(schema::integer_null("length_mm"))
        .column(schema::integer_null("width_mm"))
        .column(schema::integer_null("height_mm"))
        .column(schema::string_len_null("province_code", 16))
        .column(schema::string_len_null("commune_code", 16))
        .column(schema::string_len("currency", 3))
        .column(amount("goods_minor"))
        .column(amount("cash_minor"))
        .column(amount_null("asked_minor"))
        .column(amount("asks"))
        .column(at_null("asked_at"))
        .column(at_null("address_at"))
        .column(at_null("asked_address_at"))
        .column(schema::date_null("expected_from"))
        .column(schema::date_null("expected_to"))
        .column(schema::date_null("late_told"))
        .column(schema::string_len_null("note", 1000))
        .column(schema::string_len_null("cancel_note", 1000))
        .column(at_null("picked_up_at"))
        .column(at_null("delivered_at"))
        .column(amount_null("delivery_minutes"))
        .column(at_null("closed_at"))
        .column(at_null("cleaned_at"));
    made(table).column(at("updated_at"))
}

fn parcel_line() -> Table {
    table("shipping_parcel_line")
        .column(schema::uuid("parcel_id"))
        .column(schema::integer("position"))
        .column(schema::uuid("part_id"))
        .column(schema::uuid_null("variant_id"))
        .column(schema::string_len("sku", 100))
        .column(schema::string_len("name", 500))
        .column(amount("quantity"))
}

fn history() -> Table {
    made(
        table("shipping_history")
            .column(schema::uuid("parcel_id"))
            .column(schema::string_len("status", 16))
            .column(schema::boolean("moved"))
            .column(schema::string_len_null("reason", 32))
            .column(schema::string_len_null("place", 200))
            .column(schema::string_len_null("note", 1000))
            .column(at("happened_at")),
    )
}

fn update() -> Table {
    made(
        table("shipping_update")
            .column(schema::uuid("org_id"))
            .column(schema::uuid("space"))
            .column(schema::uuid("issuer"))
            .column(schema::text("homes"))
            .column(schema::string_len("source", 32))
            .column(schema::string_len("event_key", 200))
            .column(schema::uuid_null("parcel_id"))
            .column(schema::string_len("tracking_key", 100))
            .column(schema::string_len_null("status", 16))
            .column(at("happened_at"))
            .column(schema::string_len_null("reason", 32))
            .column(schema::string_len_null("place", 200))
            .column(amount_null("collected_minor"))
            .column(schema::boolean_null("restock"))
            .column(schema::string_len_null("note", 1000))
            .column(schema::string_len("state", 16))
            .column(schema::string_len_null("problem", 100)),
    )
    .column(at_null("done_at"))
}

fn cash() -> Table {
    table("shipping_cash")
        .column(schema::uuid("org_id"))
        .column(schema::uuid("parcel_id"))
        .column(schema::uuid("order_id"))
        .column(schema::string_len("parcel_number", 60))
        .column(schema::string_len("state", 16))
        .column(schema::string_len("currency", 3))
        .column(amount("expected_minor"))
        .column(amount_null("collected_minor"))
        .column(amount_null("other_minor"))
        .column(at_null("collected_at"))
        .column(schema::uuid_null("payment_id"))
        .column(schema::string_len_null("problem", 100))
        .column(schema::boolean("odd"))
        .column(schema::uuid_null("checked_by"))
        .column(at_null("checked_at"))
        .column(schema::string_len_null("check_note", 500))
        .column(schema::uuid_null("reported_by"))
        .column(schema::string_len_null("reported_by_kind", 16))
        .column(at("created_at"))
        .column(at("updated_at"))
}
