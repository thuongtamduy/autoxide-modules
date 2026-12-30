//! Một lần giữ luôn nằm trọn ở một khách thuê: bỏ tổng số đã giữ (để biết khi một phần nằm ở khách khác) và hạn riêng của từng dòng (luôn bằng hạn của lần
//! giữ). Phiếu chuyển `handed_over` (kho đến đã sang khách khác) thành `received`: hàng đã giao đi thì phiếu đã ghi ở phần không về, và phiếu đã xong.
//!
//! **Dừng hết máy chủ bản cũ trước khi nâng qua bản này:** bản cũ còn đọc hai cột đã bỏ.
//!
//! Lùi: hai cột tính lại từ dữ liệu đang có; phiếu nào từng là `handed_over` thì không còn biết, nên để nguyên `received`.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct OneTenant;

const HOLD: &str = "inventory_reservation";
const LINE: &str = "inventory_reservation_line";

impl Migration for OneTenant {
    fn name(&self) -> &'static str {
        "m0005_one_tenant"
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: bản này đòi dừng mọi máy chủ cũ trước khi nâng cấp, nên không bản cũ nào còn đọc hai cột.
        plan.alter_table(Alter::table(LINE).drop_column("expires_at"));
        // migration-safety: như trên.
        plan.alter_table(Alter::table(HOLD).drop_column("quantity"));
        plan.sql("UPDATE inventory_transfer SET status = 'received' WHERE status = 'handed_over'");
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(HOLD).add_column(schema::big_integer("quantity").default(0)));
        plan.sql(
            "UPDATE inventory_reservation SET quantity = \
             (SELECT COALESCE(SUM(inventory_reservation_line.quantity), 0) FROM inventory_reservation_line \
                 WHERE inventory_reservation_line.tenant_id = inventory_reservation.tenant_id \
                 AND inventory_reservation_line.reservation_id = inventory_reservation.id)",
        );
        // Dựng lại bảng thay vì thêm cột: cột về đúng chỗ cũ, trước các cột giá vốn.
        plan.rebuild_table(Rebuild::to(line()));
        plan.sql(
            "UPDATE inventory_reservation_line SET expires_at = \
             (SELECT inventory_reservation.expires_at FROM inventory_reservation \
                 WHERE inventory_reservation.tenant_id = inventory_reservation_line.tenant_id \
                 AND inventory_reservation.id = inventory_reservation_line.reservation_id)",
        );
    }
}

/// `inventory_reservation_line` của bản trước.
fn line() -> Table {
    let count = |name: &str| schema::big_integer(name);
    let positive = |name: &str| format!("CHECK (\"{name}\" >= 0)");
    Table::new(LINE)
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::uuid("reservation_id"))
        .column(schema::uuid("stock_id"))
        .column(schema::uuid("warehouse_id"))
        .column(schema::uuid("variant_id"))
        .column(schema::uuid("lot_id"))
        .column(count("quantity").extra(positive("quantity")))
        .column(count("returned").extra(positive("returned")))
        .column(count("sequence").extra(positive("sequence")))
        .column(schema::string_len("status", 16).default("held"))
        .column(schema::timestamp_with_time_zone_null("expires_at"))
        .column(count("costed").default(0).extra(positive("costed")))
        .column(count("cost_minor").default(0).extra(positive("cost_minor")))
        .column(schema::string_len_null("cost_currency", 3))
}
