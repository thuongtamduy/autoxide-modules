//! Mọi bảng của phần 1, và bảng phụ của kernel: event, hàng đợi job, giới hạn số lần.
//!
//! Các `CHECK` là chốt cuối khi có đường ghi nào đó sai: tiền không âm, không hoàn quá số đã trả, tổng luôn khớp.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs, HelperTable::Throttle];

/// Bảng, theo thứ tự tạo: bảng con sau bảng cha (luật của tách / gộp khách).
const TABLES: [&str; 13] = [
    "orders_cart",
    "orders_cart_line",
    "orders_order",
    "orders_line",
    "orders_part",
    "orders_discount",
    "orders_payment",
    "orders_return",
    "orders_return_line",
    "orders_history",
    "orders_counter",
    "orders_settings",
    "orders_shipping_method",
];

/// (bảng, tên index, cột). Danh sách nào cũng có một index bắt đầu bằng các cột `=` rồi tới cột sắp.
const INDEXES: &[(&str, &str, &[&str])] = &[
    // Dọn giỏ cũ.
    ("orders_cart", "orders_cart_age_idx", &["tenant_id", "updated_at"]),
    ("orders_order", "orders_order_list_idx", &["tenant_id", "id"]),
    ("orders_order", "orders_order_org_idx", &["tenant_id", "org_id", "id"]),
    ("orders_order", "orders_order_status_idx", &["tenant_id", "status", "id"]),
    ("orders_order", "orders_order_org_status_idx", &["tenant_id", "org_id", "status", "id"]),
    ("orders_order", "orders_order_payment_idx", &["tenant_id", "payment_status", "id"]),
    ("orders_order", "orders_order_customer_idx", &["tenant_id", "customer_id", "id"]),
    ("orders_order", "orders_order_user_idx", &["tenant_id", "user_id", "id"]),
    ("orders_order", "orders_order_number_idx", &["tenant_id", "number"]),
    // Tìm và xoá dữ liệu theo đúng một email hay số điện thoại.
    ("orders_order", "orders_order_email_idx", &["tenant_id", "buyer_email"]),
    ("orders_order", "orders_order_phone_idx", &["tenant_id", "buyer_phone"]),
    ("orders_order", "orders_order_recipient_idx", &["tenant_id", "recipient_phone"]),
    // Doanh số theo ngày.
    ("orders_order", "orders_order_placed_idx", &["tenant_id", "placed_at"]),
    ("orders_order", "orders_order_org_placed_idx", &["tenant_id", "org_id", "placed_at"]),
    // Tài khoản bị xoá thì bỏ dấu của người đó.
    ("orders_order", "orders_order_person_idx", &["tenant_id", "created_by"]),
    ("orders_line", "orders_line_order_idx", &["tenant_id", "order_id", "position"]),
    ("orders_part", "orders_part_order_idx", &["tenant_id", "order_id", "position"]),
    ("orders_discount", "orders_discount_order_idx", &["tenant_id", "order_id", "position"]),
    ("orders_payment", "orders_payment_order_idx", &["tenant_id", "order_id", "id"]),
    ("orders_payment", "orders_payment_status_idx", &["tenant_id", "status", "id"]),
    ("orders_payment", "orders_payment_person_idx", &["tenant_id", "created_by"]),
    ("orders_return", "orders_return_list_idx", &["tenant_id", "id"]),
    ("orders_return", "orders_return_org_idx", &["tenant_id", "org_id", "id"]),
    ("orders_return", "orders_return_status_idx", &["tenant_id", "status", "id"]),
    ("orders_return", "orders_return_person_idx", &["tenant_id", "created_by"]),
    ("orders_return_line", "orders_return_line_return_idx", &["tenant_id", "return_id", "id"]),
    ("orders_return_line", "orders_return_line_part_idx", &["tenant_id", "part_id"]),
    ("orders_history", "orders_history_order_idx", &["tenant_id", "order_id", "id"]),
    ("orders_history", "orders_history_person_idx", &["tenant_id", "created_by"]),
    (
        "orders_shipping_method",
        "orders_shipping_method_list_idx",
        &["tenant_id", "org_id", "position", "id"],
    ),
];

const UNIQUE: &[(&str, &str, &[&str])] = &[
    ("orders_cart", "orders_cart_user_unique", &["tenant_id", "user_id", "org_id"]),
    ("orders_cart", "orders_cart_key_unique", &["tenant_id", "key_hash"]),
    ("orders_cart_line", "orders_cart_line_unique", &["tenant_id", "cart_id", "variant_id"]),
    ("orders_order", "orders_order_number_unique", &["tenant_id", "number_space", "number"]),
    (
        "orders_order",
        "orders_order_checkout_unique",
        &["tenant_id", "checkout_space", "checkout_key"],
    ),
    ("orders_payment", "orders_payment_dedupe_unique", &["tenant_id", "dedupe", "dedupe_space"]),
    ("orders_payment", "orders_payment_key_unique", &["tenant_id", "request_key"]),
    ("orders_return", "orders_return_key_unique", &["tenant_id", "order_id", "key"]),
    ("orders_settings", "orders_settings_org_unique", &["tenant_id", "org_id"]),
];

pub(crate) struct Base;

impl Migration for Base {
    fn name(&self) -> &'static str {
        "m0001_base"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(cart());
        plan.create_table(cart_line());
        plan.create_table(order());
        plan.create_table(line());
        plan.create_table(part());
        plan.create_table(discount());
        plan.create_table(payment());
        plan.create_table(returned());
        plan.create_table(return_line());
        plan.create_table(history());
        plan.create_table(counter());
        plan.create_table(settings());
        plan.create_table(shipping_method());
        for (table, name, columns) in UNIQUE {
            plan.create_index(Index::unique(*name).on(*table, columns.iter().copied()));
        }
        for (table, name, columns) in INDEXES {
            plan.create_index(Index::new(*name).on(*table, columns.iter().copied()));
        }
        // Đơn chờ hết hạn, và việc với kho còn dở: chỉ vài dòng trong cả bảng.
        plan.create_index(
            Index::new("orders_order_due_idx")
                .on("orders_order", ["tenant_id", "expires_at"])
                .filter("expires_at IS NOT NULL"),
        );
        plan.create_index(
            Index::new("orders_order_refund_idx")
                .on("orders_order", ["tenant_id", "org_id", "id"])
                .filter("refund_since IS NOT NULL"),
        );
        for (table, name) in [
            ("orders_order", "orders_order_stock_idx"),
            ("orders_return", "orders_return_stock_idx"),
        ] {
            plan.create_index(Index::new(name).on(table, ["tenant_id", "stock_at"]).filter(
                "stock IN ('to_hold', 'to_keep', 'to_release', 'to_commit', 'to_take_back')",
            ));
        }
        helper_tables(plan, "orders", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "orders", HELPERS);
        for table in TABLES.iter().rev() {
            plan.drop_table(table);
        }
    }
}

/// Cột không bao giờ âm: tiền, số lượng.
fn amount(name: &str) -> schema::Column {
    schema::big_integer(name).extra(format!("CHECK (\"{name}\" >= 0)"))
}

fn positive(name: &str) -> schema::Column {
    schema::big_integer(name).extra(format!("CHECK (\"{name}\" > 0)"))
}

fn table(name: &str) -> Table {
    Table::new(name).column(schema::pk_uuid("id")).column(schema::uuid("tenant_id"))
}

/// Ai lập và lúc nào.
fn made(table: Table) -> Table {
    table
        .column(schema::uuid_null("created_by"))
        .column(schema::string_len("created_by_kind", 16))
        .column(schema::timestamp_with_time_zone("created_at"))
}

/// Bốn số tiền của một dòng hay một phần, và luật nối chúng.
fn sums(table: Table) -> Table {
    table
        .column(amount("amount_minor"))
        .column(amount("discount_minor"))
        .column(amount("net_minor"))
        .column(amount("tax_minor"))
        .column(schema::big_integer("total_minor").extra(
            "CHECK (\"total_minor\" = \"net_minor\" + \"tax_minor\" AND \"total_minor\" = \"amount_minor\" - \"discount_minor\")"
                .to_owned(),
        ))
}

fn cart() -> Table {
    table("orders_cart")
        .column(schema::uuid("org_id"))
        .column(schema::uuid_null("user_id"))
        .column(schema::string_len_null("key_hash", 64))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn cart_line() -> Table {
    table("orders_cart_line")
        .column(schema::uuid("cart_id"))
        .column(schema::uuid("variant_id"))
        .column(positive("quantity"))
}

fn order() -> Table {
    let table = table("orders_order")
        .column(schema::uuid("org_id"))
        .column(schema::string_len_null("number", 40))
        .column(schema::uuid("number_space"))
        .column(schema::string_len("status", 16))
        .column(schema::string_len("payment_status", 24))
        .column(schema::string_len("delivery_status", 24))
        .column(schema::string_len("stock", 16))
        .column(schema::integer("hold_attempt"))
        .column(schema::timestamp_with_time_zone("stock_at"))
        .column(schema::string_len("channel", 16))
        .column(schema::uuid_null("user_id"))
        .column(schema::boolean("by_account"))
        .column(schema::uuid_null("customer_id"))
        .column(schema::string_len("buyer_name", 200))
        .column(schema::string_len_null("buyer_email", 320))
        .column(schema::string_len_null("buyer_phone", 32))
        .column(schema::string_len_null("locale", 35))
        .column(schema::string_len_null("recipient_name", 200))
        .column(schema::string_len_null("recipient_phone", 32))
        .column(schema::string_len_null("country", 2))
        .column(schema::string_len_null("province_code", 20))
        .column(schema::string_len_null("province_name", 200))
        .column(schema::string_len_null("commune_code", 20))
        .column(schema::string_len_null("commune_name", 200))
        .column(schema::string_len_null("address_line", 300))
        .column(schema::string_len_null("note", 1000))
        .column(schema::string_len_null("staff_note", 1000))
        .column(schema::string_len("currency", 3))
        .column(amount("goods_minor"))
        .column(amount("discount_minor"))
        .column(amount("shipping_minor"))
        .column(amount("net_minor"))
        .column(amount("tax_minor"))
        .column(schema::big_integer("total_minor").extra(
            "CHECK (\"total_minor\" = \"net_minor\" + \"tax_minor\" AND \"total_minor\" = \"goods_minor\" - \"discount_minor\" + \"shipping_minor\")"
                .to_owned(),
        ))
        .column(schema::big_integer("agreed_minor").extra(
            "CHECK (\"agreed_minor\" >= \"total_minor\")".to_owned(),
        ))
        .column(schema::date("taxed_on"))
        .column(schema::boolean("tax_final"))
        .column(schema::string_len("tax_method", 16))
        .column(amount("paid_minor"))
        .column(schema::big_integer("refunded_minor").extra(
            "CHECK (\"refunded_minor\" >= 0 AND \"refunded_minor\" <= \"paid_minor\")".to_owned(),
        ))
        .column(schema::big_integer("refunding_minor").extra(
            "CHECK (\"refunding_minor\" >= 0 AND \"refunding_minor\" <= \"refunded_minor\")".to_owned(),
        ))
        .column(schema::big_integer("returned_minor").extra(
            "CHECK (\"returned_minor\" >= 0 AND \"returned_minor\" <= \"total_minor\")".to_owned(),
        ))
        .column(schema::timestamp_with_time_zone_null("refund_since"))
        .column(schema::string_len("payment_method", 40))
        .column(schema::string_len("shipping_method", 200))
        .column(schema::boolean("pickup"))
        .column(schema::integer_null("confirmed_age"))
        .column(schema::integer("return_days"))
        .column(schema::string_len("checkout_key", 100))
        .column(schema::string_len("checkout_space", 100))
        .column(schema::string_len("asked", 64))
        .column(schema::uuid_null("cart_id"))
        .column(schema::string_len_null("access_hash", 64))
        .column(schema::timestamp_with_time_zone_null("expires_at"))
        .column(schema::string_len_null("cancel_reason", 32))
        .column(schema::string_len_null("carrier", 100))
        .column(schema::string_len_null("tracking_code", 100))
        .column(schema::timestamp_with_time_zone_null("placed_at"))
        .column(schema::timestamp_with_time_zone_null("confirmed_at"))
        .column(schema::timestamp_with_time_zone_null("shipped_at"))
        .column(schema::timestamp_with_time_zone_null("delivered_at"))
        .column(schema::timestamp_with_time_zone_null("delivery_recorded_at"))
        .column(schema::timestamp_with_time_zone_null("completed_at"))
        .column(schema::timestamp_with_time_zone_null("cancelled_at"))
        .column(schema::timestamp_with_time_zone_null("erase_asked_at"))
        .column(schema::timestamp_with_time_zone_null("erased_at"))
        .column(schema::timestamp_with_time_zone_null("names_erased_at"));
    made(table).column(schema::timestamp_with_time_zone("updated_at"))
}

fn line() -> Table {
    sums(
        table("orders_line")
            .column(schema::uuid("order_id"))
            .column(schema::integer("position"))
            .column(schema::string_len("kind", 16))
            .column(schema::uuid_null("variant_id"))
            .column(schema::uuid_null("product_id"))
            .column(schema::string_len("sku", 100))
            .column(schema::text("name"))
            .column(schema::text("label"))
            .column(schema::string_len("unit", 100))
            .column(schema::uuid_null("image_file_id"))
            .column(positive("quantity"))
            .column(amount("unit_price_minor"))
            .column(schema::boolean("price_includes_tax"))
            .column(schema::uuid_null("price_list_id")),
    )
}

fn part() -> Table {
    sums(
        table("orders_part")
            .column(schema::uuid("order_id"))
            .column(schema::uuid("line_id"))
            .column(schema::integer("position"))
            .column(schema::string_len("kind", 16))
            .column(schema::uuid_null("variant_id"))
            .column(schema::string_len("sku", 100))
            .column(schema::text("name"))
            .column(schema::text("label"))
            .column(schema::string_len("unit", 100))
            .column(positive("quantity"))
            .column(schema::string_len_null("tax_category", 64))
            .column(schema::string_len("tax_rate", 32)),
    )
    .column(schema::string_len("quoted_tax_rate", 32))
    .column(amount("quoted_tax_minor"))
    .column(schema::big_integer("returned_quantity").extra(
        "CHECK (\"returned_quantity\" >= 0 AND \"returned_quantity\" <= \"quantity\")".to_owned(),
    ))
}

fn discount() -> Table {
    table("orders_discount")
        .column(schema::uuid("order_id"))
        .column(schema::integer("position"))
        .column(schema::string_len("source", 16))
        .column(schema::string_len_null("code", 100))
        .column(schema::string_len("label", 200))
        .column(amount("amount_minor"))
}

fn payment() -> Table {
    made(
        table("orders_payment")
            .column(schema::uuid("order_id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("kind", 16))
            .column(schema::string_len("method", 40))
            .column(schema::string_len("status", 16))
            .column(positive("amount_minor"))
            .column(schema::string_len("currency", 3))
            .column(schema::string_len_null("reference", 100))
            .column(schema::string_len_null("dedupe", 200))
            .column(schema::uuid("dedupe_space"))
            .column(schema::string_len_null("request_key", 150))
            .column(schema::uuid_null("payment_id"))
            .column(schema::uuid_null("return_id"))
            .column(schema::string_len_null("note", 500)),
    )
    .column(schema::timestamp_with_time_zone_null("settled_at"))
    .column(schema::boolean("settled_by_hand"))
    .column(schema::timestamp_with_time_zone_null("owed_since"))
    .column(schema::uuid_null("recorded_as"))
    .column(schema::boolean("confirmed"))
    .column(schema::timestamp_with_time_zone("updated_at"))
}

fn returned() -> Table {
    made(
        table("orders_return")
            .column(schema::uuid("order_id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("status", 16))
            .column(schema::string_len("reason", 32))
            .column(schema::string_len_null("note", 1000))
            .column(schema::string_len_null("answer", 1000))
            .column(schema::boolean("by_buyer"))
            .column(schema::string_len("asked", 64))
            .column(schema::string_len("key", 100))
            .column(schema::string_len("stock", 16))
            .column(schema::timestamp_with_time_zone("stock_at"))
            .column(amount("total_minor"))
            .column(amount("tax_minor")),
    )
    .column(schema::timestamp_with_time_zone_null("received_at"))
    .column(schema::timestamp_with_time_zone("updated_at"))
}

fn return_line() -> Table {
    table("orders_return_line")
        .column(schema::uuid("return_id"))
        .column(schema::uuid("part_id"))
        .column(positive("quantity"))
        .column(schema::boolean("restock"))
        .column(amount("net_minor"))
        .column(amount("tax_minor"))
        .column(amount("total_minor"))
}

fn history() -> Table {
    made(
        table("orders_history")
            .column(schema::uuid("order_id"))
            .column(schema::string_len("action", 32))
            .column(schema::string_len("status_before", 16))
            .column(schema::string_len("status_after", 16))
            .column(schema::string_len_null("note", 1000)),
    )
}

fn counter() -> Table {
    Table::new("orders_counter")
        .column(schema::uuid("tenant_id"))
        .column(schema::date("day"))
        .column(positive("last"))
        .primary_key(["tenant_id", "day"])
}

fn settings() -> Table {
    table("orders_settings")
        .column(schema::uuid("org_id"))
        .column(schema::string_len_null("tax_method", 16))
        .column(schema::boolean_null("cod"))
        .column(schema::boolean_null("bank_transfer"))
        .column(schema::string_len_null("bank_instructions", 1000))
        .column(schema::integer_null("payment_hours"))
        .column(schema::integer_null("answer_hours"))
        .column(schema::integer_null("return_days"))
        .column(schema::string_len_null("shipping_tax_category", 64))
        .column(schema::timestamp_with_time_zone("updated_at"))
}

fn shipping_method() -> Table {
    table("orders_shipping_method")
        .column(schema::uuid("org_id"))
        .column(schema::string_len("name", 200))
        .column(schema::boolean("pickup"))
        .column(amount("fee_minor"))
        .column(schema::string_len("currency", 3))
        .column(schema::big_integer_null("free_from_minor"))
        .column(schema::string_len("province_codes", 1000))
        .column(schema::boolean("active"))
        .column(schema::integer("position"))
        .column(schema::timestamp_with_time_zone("updated_at"))
}
