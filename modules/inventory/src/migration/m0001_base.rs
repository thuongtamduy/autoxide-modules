//! Mọi bảng của phần 1, và bảng phụ của kernel: event, hàng đợi job.
//!
//! Hai bảng số lượng có `CHECK … >= 0`: code đã kiểm trước, đây là chốt cuối khi có đường ghi nào đó sai. Khoá chính (khách, id) chỉ ở
//! `inventory_reservation`: tách khách có lúc CHÉP nó (`relocation.rs`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::search::{create_text_index, drop_text_index};

const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

/// Bảng, theo thứ tự tạo: bảng con sau bảng cha (luật của tách / gộp khách).
const TABLES: [&str; 11] = [
    "inventory_warehouse",
    "inventory_stock",
    "inventory_lot",
    "inventory_entry",
    "inventory_movement",
    "inventory_reservation",
    "inventory_reservation_line",
    "inventory_transfer",
    "inventory_transfer_line",
    "inventory_count",
    "inventory_count_line",
];

/// (bảng, tên index, cột). Danh sách nào cũng có một index bắt đầu bằng các cột `=` rồi tới cột sắp.
const INDEXES: &[(&str, &str, &[&str])] = &[
    ("inventory_warehouse", "inventory_warehouse_list_idx", &["tenant_id", "priority", "id"]),
    (
        "inventory_warehouse",
        "inventory_warehouse_org_idx",
        &["tenant_id", "org_id", "priority", "id"],
    ),
    ("inventory_stock", "inventory_stock_list_idx", &["tenant_id", "id"]),
    ("inventory_stock", "inventory_stock_org_idx", &["tenant_id", "org_id", "id"]),
    ("inventory_stock", "inventory_stock_warehouse_idx", &["tenant_id", "warehouse_id", "id"]),
    ("inventory_stock", "inventory_stock_variant_idx", &["tenant_id", "variant_id", "id"]),
    // Danh sách và số liệu "sắp hết", "hết hàng".
    ("inventory_stock", "inventory_stock_level_idx", &["tenant_id", "level", "id"]),
    ("inventory_stock", "inventory_stock_org_level_idx", &["tenant_id", "org_id", "level", "id"]),
    // Lượt báo gộp theo giờ (`notice.rs`).
    ("inventory_stock", "inventory_stock_told_idx", &["tenant_id", "level_at"]),
    ("inventory_lot", "inventory_lot_list_idx", &["tenant_id", "id"]),
    ("inventory_lot", "inventory_lot_org_idx", &["tenant_id", "org_id", "id"]),
    ("inventory_lot", "inventory_lot_warehouse_idx", &["tenant_id", "warehouse_id", "id"]),
    ("inventory_lot", "inventory_lot_variant_idx", &["tenant_id", "variant_id", "id"]),
    ("inventory_lot", "inventory_lot_expiry_idx", &["tenant_id", "expires_on", "id"]),
    ("inventory_entry", "inventory_entry_list_idx", &["tenant_id", "id"]),
    ("inventory_entry", "inventory_entry_org_idx", &["tenant_id", "org_id", "id"]),
    ("inventory_entry", "inventory_entry_warehouse_idx", &["tenant_id", "warehouse_id", "id"]),
    ("inventory_entry", "inventory_entry_variant_idx", &["tenant_id", "variant_id", "id"]),
    ("inventory_entry", "inventory_entry_source_idx", &["tenant_id", "source_id", "id"]),
    ("inventory_entry", "inventory_entry_reference_idx", &["tenant_id", "reference", "id"]),
    // Tài khoản bị xoá thì bỏ dấu của người đó (`people.rs`).
    ("inventory_entry", "inventory_entry_person_idx", &["tenant_id", "created_by"]),
    ("inventory_movement", "inventory_movement_person_idx", &["tenant_id", "created_by"]),
    ("inventory_reservation", "inventory_reservation_org_idx", &["tenant_id", "org_id", "id"]),
    (
        "inventory_reservation",
        "inventory_reservation_due_idx",
        &["tenant_id", "status", "expires_at"],
    ),
    ("inventory_reservation", "inventory_reservation_person_idx", &["tenant_id", "created_by"]),
    (
        "inventory_reservation_line",
        "inventory_reservation_line_list_idx",
        &["tenant_id", "reservation_id", "id"],
    ),
    (
        "inventory_reservation_line",
        "inventory_reservation_line_org_idx",
        &["tenant_id", "org_id", "reservation_id"],
    ),
    // Đơn đặt trước nào tới sớm hơn (`holds.rs`).
    (
        "inventory_reservation_line",
        "inventory_reservation_line_lot_idx",
        &["tenant_id", "lot_id", "sequence"],
    ),
    ("inventory_transfer", "inventory_transfer_list_idx", &["tenant_id", "id"]),
    ("inventory_transfer", "inventory_transfer_org_idx", &["tenant_id", "org_id", "id"]),
    ("inventory_transfer", "inventory_transfer_to_idx", &["tenant_id", "to_org_id", "id"]),
    (
        "inventory_transfer_line",
        "inventory_transfer_line_list_idx",
        &["tenant_id", "transfer_id", "id"],
    ),
    ("inventory_count", "inventory_count_list_idx", &["tenant_id", "id"]),
    ("inventory_count", "inventory_count_org_idx", &["tenant_id", "org_id", "id"]),
];

const UNIQUE: &[(&str, &str, &[&str])] = &[
    ("inventory_warehouse", "inventory_warehouse_code_unique", &["tenant_id", "code"]),
    ("inventory_stock", "inventory_stock_unique", &["tenant_id", "warehouse_id", "variant_id"]),
    ("inventory_lot", "inventory_lot_unique", &["tenant_id", "stock_id", "code", "promise"]),
    ("inventory_entry", "inventory_entry_sequence_unique", &["tenant_id", "stock_id", "sequence"]),
    ("inventory_movement", "inventory_movement_key_unique", &["tenant_id", "hold_id", "key"]),
    (
        "inventory_reservation",
        "inventory_reservation_key_unique",
        &["tenant_id", "key", "owner", "space"],
    ),
    (
        "inventory_count_line",
        "inventory_count_line_unique",
        &["tenant_id", "count_id", "variant_id", "lot_code"],
    ),
];

pub(crate) struct Base;

impl Migration for Base {
    fn name(&self) -> &'static str {
        "m0001_base"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(warehouse());
        plan.create_table(stock());
        plan.create_table(lot());
        plan.create_table(entry());
        plan.create_table(movement());
        plan.create_table(reservation());
        plan.create_table(reservation_line());
        plan.create_table(transfer());
        plan.create_table(transfer_line());
        plan.create_table(count());
        plan.create_table(count_line());
        for (table, name, columns) in UNIQUE {
            plan.create_index(Index::unique(*name).on(*table, columns.iter().copied()));
        }
        for (table, name, columns) in INDEXES {
            plan.create_index(Index::new(*name).on(*table, columns.iter().copied()));
        }
        // "Đang tới" của một kho: chỉ dòng của phiếu đang đi đường.
        plan.create_index(
            Index::new("inventory_transfer_line_open_idx")
                .on("inventory_transfer_line", ["tenant_id", "to_warehouse_id", "variant_id"])
                .filter("open"),
        );
        create_text_index(plan, "inventory_warehouse", "search_text");
        create_text_index(plan, "inventory_lot", "search_text");
        helper_tables(plan, "inventory", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "inventory", HELPERS);
        drop_text_index(plan, "inventory_lot", "search_text");
        drop_text_index(plan, "inventory_warehouse", "search_text");
        for table in TABLES.iter().rev() {
            plan.drop_table(table);
        }
    }
}

/// Cột số lượng không bao giờ âm.
fn quantity(name: &str) -> schema::Column {
    schema::big_integer(name).extra(format!("CHECK (\"{name}\" >= 0)"))
}

/// Ai lập và lúc nào.
fn made(table: Table) -> Table {
    table
        .column(schema::uuid_null("created_by"))
        .column(schema::string_len("created_by_kind", 16))
        .column(schema::timestamp_with_time_zone("created_at"))
}

fn table(name: &str) -> Table {
    Table::new(name).column(schema::pk_uuid("id")).column(schema::uuid("tenant_id"))
}

fn warehouse() -> Table {
    table("inventory_warehouse")
        .column(schema::uuid("org_id"))
        .column(schema::string_len("code", 32))
        .column(schema::string_len("name", 200))
        .column(schema::string_len_null("address", 500))
        .column(schema::boolean("active"))
        .column(schema::integer("priority"))
        .column(schema::string_len("serves", 16))
        .column(schema::boolean("allow_backorder"))
        .column(schema::text("search_text"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn stock() -> Table {
    table("inventory_stock")
        .column(schema::uuid("org_id"))
        .column(schema::uuid("warehouse_id"))
        .column(schema::uuid("variant_id"))
        .column(quantity("on_hand"))
        .column(quantity("reserved"))
        .column(quantity("sequence"))
        .column(schema::string_len("level", 16))
        .column(schema::timestamp_with_time_zone("level_at"))
        .column(schema::big_integer_null("low_threshold"))
        .column(schema::boolean_null("allow_backorder"))
        .column(schema::timestamp_with_time_zone("settings_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn lot() -> Table {
    table("inventory_lot")
        .column(schema::uuid("org_id"))
        .column(schema::uuid("stock_id"))
        .column(schema::uuid("warehouse_id"))
        .column(schema::uuid("variant_id"))
        .column(schema::string_len("code", 64))
        .column(schema::date_null("manufactured_on"))
        .column(schema::date_null("expires_on"))
        .column(quantity("on_hand"))
        .column(quantity("reserved"))
        .column(schema::boolean("promise"))
        .column(quantity("corrected"))
        .column(schema::integer("told"))
        .column(schema::text("search_text"))
        .column(schema::timestamp_with_time_zone("created_at"))
}

fn entry() -> Table {
    made(
        table("inventory_entry")
            .column(schema::uuid("org_id"))
            .column(schema::uuid("stock_id"))
            .column(schema::uuid("warehouse_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::uuid("lot_id"))
            .column(schema::big_integer("sequence"))
            .column(schema::string_len("kind", 16))
            .column(schema::big_integer("on_hand_delta"))
            .column(schema::big_integer("reserved_delta"))
            .column(quantity("on_hand_after"))
            .column(quantity("reserved_after"))
            .column(schema::string_len("reason", 32))
            .column(schema::string_len_null("reference", 100))
            .column(schema::uuid("source_id"))
            .column(schema::big_integer_null("unit_cost_minor"))
            .column(schema::string_len_null("unit_cost_currency", 3)),
    )
}

fn movement() -> Table {
    made(
        table("inventory_movement")
            .column(schema::uuid("org_id"))
            .column(schema::uuid("warehouse_id"))
            .column(schema::string_len("kind", 16))
            .column(schema::string_len("reason", 32))
            .column(schema::string_len_null("reference", 100))
            .column(schema::string_len_null("note", 500))
            .column(schema::uuid_null("hold_id"))
            .column(schema::string_len_null("key", 100))
            .column(schema::text_null("asked")),
    )
}

fn reservation() -> Table {
    made(
        Table::new("inventory_reservation")
            .column(schema::uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("key", 100))
            .column(schema::string_len("owner", 40))
            .column(schema::uuid("space"))
            .column(schema::string_len("status", 16))
            .column(schema::text("asked"))
            .column(schema::timestamp_with_time_zone_null("expires_at")),
    )
    .column(schema::timestamp_with_time_zone("updated_at"))
    .primary_key(["tenant_id", "id"])
}

fn reservation_line() -> Table {
    table("inventory_reservation_line")
        .column(schema::uuid("org_id"))
        .column(schema::uuid("reservation_id"))
        .column(schema::uuid("stock_id"))
        .column(schema::uuid("warehouse_id"))
        .column(schema::uuid("variant_id"))
        .column(schema::uuid("lot_id"))
        .column(quantity("quantity"))
        .column(quantity("returned"))
        .column(quantity("sequence"))
}

fn transfer() -> Table {
    table("inventory_transfer")
        .column(schema::uuid("org_id"))
        .column(schema::uuid("from_warehouse_id"))
        .column(schema::uuid("to_warehouse_id"))
        .column(schema::uuid("to_org_id"))
        .column(schema::string_len("status", 16))
        .column(schema::string_len_null("reference", 100))
        .column(schema::string_len_null("note", 500))
        .column(schema::uuid_null("created_by"))
        .column(schema::string_len("created_by_kind", 16))
        .column(schema::timestamp_with_time_zone("sent_at"))
        .column(schema::timestamp_with_time_zone_null("closed_at"))
        .column(schema::uuid_null("closed_by"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn transfer_line() -> Table {
    table("inventory_transfer_line")
        .column(schema::uuid("transfer_id"))
        .column(schema::uuid("to_warehouse_id"))
        .column(schema::uuid("variant_id"))
        .column(schema::uuid("lot_id"))
        .column(schema::string_len("lot_code", 64))
        .column(schema::date_null("manufactured_on"))
        .column(schema::date_null("expires_on"))
        .column(quantity("quantity"))
        .column(schema::big_integer_null("received"))
        .column(schema::boolean("open"))
}

fn count() -> Table {
    made(
        table("inventory_count")
            .column(schema::uuid("org_id"))
            .column(schema::uuid("warehouse_id"))
            .column(schema::string_len("status", 16))
            .column(schema::string_len_null("reference", 100))
            .column(schema::string_len_null("note", 500)),
    )
    .column(schema::timestamp_with_time_zone_null("closed_at"))
    .column(schema::uuid_null("closed_by"))
    .column(schema::timestamp_with_time_zone("updated_at"))
}

fn count_line() -> Table {
    table("inventory_count_line")
        .column(schema::uuid("count_id"))
        .column(schema::uuid("variant_id"))
        .column(schema::string_len("lot_code", 64))
        .column(schema::date_null("manufactured_on"))
        .column(schema::date_null("expires_on"))
        .column(quantity("counted"))
        .column(quantity("expected"))
        .column(quantity("sequence"))
}
