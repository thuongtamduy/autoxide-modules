//! Phần 2: giá vốn, sê-ri, nhà cung cấp và đơn mua, chỗ để hàng, chuyển kho nhận nhiều lần, kiểm kê theo khu và đếm mù.
//!
//! Hàng đang có từ trước chưa biết giá vốn (`costed = 0`): không suy ra từ đơn giá đã ghi trên phiếu nhập cũ, vì bản trước không tính giá xuất nên không biết phần
//! nào của mỗi phiếu còn trong kho. Người dùng khai giá vốn của hàng đang có một lần (`costs.rs`, hay file `inventory.costs`).
//!
//! `CHECK` của hai cột đếm (`costed`, `serials`) so với `on_hand`: chốt cuối khi có đường ghi nào đó sai.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::search::{create_text_index, drop_text_index};

pub(crate) struct CostsAndPapers;

const STOCK: &str = "inventory_stock";
const LOT: &str = "inventory_lot";
const ENTRY: &str = "inventory_entry";
const MOVEMENT: &str = "inventory_movement";
const HOLD_LINE: &str = "inventory_reservation_line";
const TRANSFER: &str = "inventory_transfer";
const TRANSFER_LINE: &str = "inventory_transfer_line";
const COUNT: &str = "inventory_count";
const COUNT_LINE: &str = "inventory_count_line";
const SUPPLIER: &str = "inventory_supplier";
const PURCHASE: &str = "inventory_purchase";
const PURCHASE_LINE: &str = "inventory_purchase_line";
const SERIAL: &str = "inventory_serial";
const SERIAL_MOVE: &str = "inventory_serial_move";
const REQUEST: &str = "inventory_request";

/// Bảng mới, bảng con sau bảng cha.
const TABLES: [&str; 6] = [SUPPLIER, PURCHASE, PURCHASE_LINE, SERIAL, SERIAL_MOVE, REQUEST];

const INDEXES: &[(&str, &str, &[&str])] = &[
    (STOCK, "inventory_stock_location_idx", &["tenant_id", "warehouse_id", "location", "id"]),
    // Lượt đầu ngày: lô vừa qua ngày cuối được bán.
    (LOT, "inventory_lot_sell_until_idx", &["tenant_id", "sell_until", "id"]),
    // Lệch chưa giải quyết.
    (TRANSFER, "inventory_transfer_discrepancy_idx", &["tenant_id", "discrepancy", "org_id", "id"]),
    (TRANSFER, "inventory_transfer_reference_idx", &["tenant_id", "reference", "id"]),
    (SUPPLIER, "inventory_supplier_list_idx", &["tenant_id", "code", "id"]),
    (SUPPLIER, "inventory_supplier_org_idx", &["tenant_id", "org_id", "code", "id"]),
    (PURCHASE, "inventory_purchase_list_idx", &["tenant_id", "id"]),
    (PURCHASE, "inventory_purchase_org_idx", &["tenant_id", "org_id", "id"]),
    (PURCHASE, "inventory_purchase_warehouse_idx", &["tenant_id", "warehouse_id", "id"]),
    (PURCHASE, "inventory_purchase_supplier_idx", &["tenant_id", "supplier_id", "id"]),
    (PURCHASE, "inventory_purchase_status_idx", &["tenant_id", "status", "id"]),
    // Trễ hẹn.
    (PURCHASE, "inventory_purchase_expected_idx", &["tenant_id", "status", "expected_on"]),
    (PURCHASE, "inventory_purchase_person_idx", &["tenant_id", "created_by"]),
    (PURCHASE, "inventory_purchase_reference_idx", &["tenant_id", "reference", "id"]),
    (PURCHASE_LINE, "inventory_purchase_line_list_idx", &["tenant_id", "purchase_id", "position"]),
    (MOVEMENT, "inventory_movement_purchase_idx", &["tenant_id", "purchase_id", "id"]),
    (SERIAL, "inventory_serial_list_idx", &["tenant_id", "id"]),
    (SERIAL, "inventory_serial_org_idx", &["tenant_id", "org_id", "id"]),
    (SERIAL, "inventory_serial_code_idx", &["tenant_id", "code", "id"]),
    (SERIAL, "inventory_serial_warehouse_idx", &["tenant_id", "warehouse_id", "id"]),
    (SERIAL, "inventory_serial_state_idx", &["tenant_id", "state", "id"]),
    (SERIAL, "inventory_serial_variant_idx", &["tenant_id", "variant_id", "state", "id"]),
    (SERIAL, "inventory_serial_hold_idx", &["tenant_id", "hold_id", "id"]),
    (SERIAL, "inventory_serial_transfer_idx", &["tenant_id", "transfer_line_id"]),
    (SERIAL_MOVE, "inventory_serial_move_list_idx", &["tenant_id", "serial_id", "id"]),
];

const UNIQUE: &[(&str, &str, &[&str])] = &[
    (SERIAL, "inventory_serial_unique", &["tenant_id", "warehouse_id", "variant_id", "code"]),
    (REQUEST, "inventory_request_unique", &["tenant_id", "warehouse_id", "command", "key"]),
];

/// Đang tới từ nhà cung cấp: chỉ dòng còn chờ.
const COMING_INDEX: &str = "inventory_purchase_line_open_idx";

/// Số không bao giờ âm, có sẵn là 0.
fn number(name: &str) -> schema::Column {
    schema::big_integer(name).default(0).extra(format!("CHECK (\"{name}\" >= 0)"))
}

/// Không bao giờ âm, cũng không hơn số có sẵn của lô.
fn part_of_lot(name: &str) -> schema::Column {
    let check = format!("CHECK (\"{name}\" >= 0 AND \"{name}\" <= \"on_hand\")");
    schema::big_integer(name).default(0).extra(check)
}

fn currency() -> schema::Column {
    schema::string_len_null("cost_currency", 3)
}

/// (bảng, cột thêm vào), theo thứ tự thêm.
fn columns() -> Vec<(&'static str, schema::Column, &'static str)> {
    vec![
        (STOCK, schema::big_integer_null("reorder_to"), "reorder_to"),
        (STOCK, schema::integer_null("min_days_left"), "min_days_left"),
        (STOCK, schema::string_len_null("location", 64), "location"),
        (LOT, schema::date_null("sell_until"), "sell_until"),
        (LOT, part_of_lot("costed"), "costed"),
        (LOT, number("cost_minor"), "cost_minor"),
        (LOT, currency(), "cost_currency"),
        (LOT, part_of_lot("serials"), "serials"),
        (ENTRY, schema::big_integer("costed_delta").default(0), "costed_delta"),
        (ENTRY, schema::big_integer("cost_delta_minor").default(0), "cost_delta_minor"),
        (ENTRY, currency(), "cost_currency"),
        (MOVEMENT, schema::uuid_null("purchase_id"), "purchase_id"),
        (HOLD_LINE, number("costed"), "costed"),
        (HOLD_LINE, number("cost_minor"), "cost_minor"),
        (HOLD_LINE, currency(), "cost_currency"),
        (TRANSFER, schema::boolean("discrepancy").default(false), "discrepancy"),
        (TRANSFER, schema::timestamp_with_time_zone_null("settled_at"), "settled_at"),
        (TRANSFER, schema::uuid_null("settled_by"), "settled_by"),
        (TRANSFER_LINE, number("extra"), "extra"),
        (TRANSFER_LINE, number("returned"), "returned"),
        (TRANSFER_LINE, number("lost"), "lost"),
        (TRANSFER_LINE, number("sent_costed"), "sent_costed"),
        (TRANSFER_LINE, number("sent_cost_minor"), "sent_cost_minor"),
        (TRANSFER_LINE, schema::string_len_null("sent_cost_currency", 3), "sent_cost_currency"),
        (TRANSFER_LINE, number("costed"), "costed"),
        (TRANSFER_LINE, number("cost_minor"), "cost_minor"),
        (TRANSFER_LINE, currency(), "cost_currency"),
        (COUNT, schema::string_len_null("location", 64), "location"),
        (COUNT, schema::boolean("blind").default(false), "blind"),
        (COUNT_LINE, schema::string_len_null("reason", 32), "reason"),
    ]
}

/// Dòng của phiếu ở trạng thái `status`.
fn of_transfer(status: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM inventory_transfer WHERE inventory_transfer.tenant_id = inventory_transfer_line.tenant_id \
         AND inventory_transfer.id = inventory_transfer_line.transfer_id AND inventory_transfer.status = '{status}')"
    )
}

impl Migration for CostsAndPapers {
    fn name(&self) -> &'static str {
        "m0004_costs_and_papers"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, column, _) in columns() {
            plan.alter_table(Alter::table(table).add_column(column));
        }
        plan.sql("UPDATE inventory_lot SET sell_until = expires_on WHERE expires_on IS NOT NULL");
        // Phiếu cũ: đã huỷ là hàng đã về hết; nhận thiếu thì phần thiếu đã được coi là mất, không mở ra chờ giải quyết nữa.
        plan.sql(format!(
            "UPDATE inventory_transfer_line SET returned = quantity - COALESCE(received, 0) WHERE {}",
            of_transfer("cancelled")
        ));
        plan.sql(format!(
            "UPDATE inventory_transfer_line SET lost = quantity - COALESCE(received, quantity) WHERE {}",
            of_transfer("received")
        ));
        plan.create_table(supplier());
        plan.create_table(purchase());
        plan.create_table(purchase_line());
        plan.create_table(serial());
        plan.create_table(serial_move());
        plan.create_table(request());
        for (table, name, columns) in UNIQUE {
            plan.create_index(Index::unique(*name).on(*table, columns.iter().copied()));
        }
        for (table, name, columns) in INDEXES {
            plan.create_index(Index::new(*name).on(*table, columns.iter().copied()));
        }
        plan.create_index(
            Index::new(COMING_INDEX)
                .on(PURCHASE_LINE, ["tenant_id", "warehouse_id", "variant_id"])
                .filter("open"),
        );
        create_text_index(plan, SUPPLIER, "search_text");
    }

    fn down(&self, plan: &mut Plan) {
        drop_text_index(plan, SUPPLIER, "search_text");
        // Chỉ mục trên cột sắp bỏ của bảng cũ: SQLite không bỏ cột còn nằm trong chỉ mục.
        for (table, name, _) in INDEXES.iter().rev().filter(|(table, ..)| !TABLES.contains(table)) {
            plan.drop_index(name, table);
        }
        for table in TABLES.iter().rev() {
            plan.drop_table(table);
        }
        // Bản trước nhận hay huỷ CẢ dòng một lần: phiếu đã nhận một phần thì chỉ để lại phần còn trên đường, không thì phần đã nhận vào kho lần nữa.
        let open = of_transfer("in_transit");
        plan.sql(format!(
            "DELETE FROM inventory_transfer_line WHERE quantity = COALESCE(received, 0) AND {open}"
        ));
        plan.sql(format!(
            "UPDATE inventory_transfer_line SET quantity = quantity - received, received = NULL WHERE received IS NOT NULL AND {open}"
        ));
        // Dòng đã về hết thì không còn gì để kể. Bỏ TRƯỚC câu dưới: sau đó thì `quantity` không còn là số đã gửi.
        plan.sql(format!(
            "DELETE FROM inventory_transfer_line WHERE returned > 0 AND quantity = returned AND COALESCE(received, 0) = 0 AND {}",
            of_transfer("received")
        ));
        // Phần đã về kho đi của phiếu nhận một phần: bản trước không có chỗ ghi, và nâng lại thì nó không được thành hàng mất.
        plan.sql(format!(
            "UPDATE inventory_transfer_line SET quantity = quantity - returned WHERE quantity > returned AND {}",
            of_transfer("received")
        ));
        // Bản trước không biết phiếu nào đã giao luôn cho khách khác: với nó thì phiếu đó đã xong.
        plan.sql("UPDATE inventory_transfer SET status = 'cancelled' WHERE status = 'handed_over'");
        // Dòng sổ chỉ đổi giá vốn không có chỗ ở bản trước, mà bỏ nó đi thì số thứ tự thủng: ghi lại thành điều chỉnh 0.
        plan.sql("UPDATE inventory_entry SET kind = 'adjustment' WHERE kind = 'cost'");
        for (table, _, name) in columns().into_iter().rev() {
            plan.alter_table(Alter::table(table).drop_column(name));
        }
    }
}

fn table(name: &str) -> Table {
    Table::new(name).column(schema::pk_uuid("id")).column(schema::uuid("tenant_id"))
}

/// Khoá chính (khách, id): tách khách thì nhà cung cấp ở nút trên được CHÉP cho nhánh (`relocation.rs`).
fn supplier() -> Table {
    Table::new(SUPPLIER)
        .column(schema::uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::string_len("code", 32))
        .column(schema::string_len("name", 200))
        .column(schema::string_len_null("tax_code", 20))
        .column(schema::integer_null("lead_days"))
        .column(schema::string_len_null("note", 500))
        .column(schema::boolean("active"))
        .column(schema::text("search_text"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
        .primary_key(["tenant_id", "id"])
}

fn purchase() -> Table {
    table(PURCHASE)
        .column(schema::uuid("org_id"))
        .column(schema::uuid("warehouse_id"))
        .column(schema::uuid_null("supplier_id"))
        .column(schema::string_len("status", 16))
        .column(schema::string_len("currency", 3))
        .column(schema::string_len_null("reference", 100))
        .column(schema::string_len_null("note", 500))
        .column(schema::date_null("expected_on"))
        .column(schema::boolean("told"))
        .column(schema::uuid_null("created_by"))
        .column(schema::string_len("created_by_kind", 16))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone_null("closed_at"))
        .column(schema::uuid_null("closed_by"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn purchase_line() -> Table {
    table(PURCHASE_LINE)
        .column(schema::uuid("purchase_id"))
        .column(schema::uuid("warehouse_id"))
        .column(schema::uuid("variant_id"))
        .column(schema::integer("position"))
        .column(number("quantity"))
        .column(number("received"))
        .column(schema::big_integer_null("unit_cost_minor"))
        .column(schema::boolean("open"))
}

fn serial() -> Table {
    table(SERIAL)
        .column(schema::uuid("org_id"))
        .column(schema::uuid("warehouse_id"))
        .column(schema::uuid("variant_id"))
        .column(schema::uuid("lot_id"))
        .column(schema::string_len("code", 64))
        .column(schema::string_len("state", 16))
        .column(schema::uuid_null("hold_id"))
        .column(schema::uuid_null("transfer_line_id"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn serial_move() -> Table {
    table(SERIAL_MOVE)
        .column(schema::uuid("serial_id"))
        .column(schema::string_len("state", 16))
        .column(schema::uuid_null("source_id"))
        .column(schema::timestamp_with_time_zone("created_at"))
}

fn request() -> Table {
    table(REQUEST)
        .column(schema::uuid("org_id"))
        .column(schema::uuid("warehouse_id"))
        .column(schema::string_len("command", 32))
        .column(schema::string_len("key", 100))
        .column(schema::string_len("asked", 64))
        .column(schema::uuid("document_id"))
        .column(schema::timestamp_with_time_zone("created_at"))
}
