//! Mỗi dòng của lần giữ tự mang trạng thái và hạn của nó (`standing.rs`), để tách rồi gộp khách không làm lẫn phần của kho này với kho kia.
//!
//! Dòng có sẵn: trạng thái lấy từ SỔ KHO, không lấy từ lần giữ. Sổ đi theo kho nên luôn đúng, kể cả ở database đã tách rồi gộp bằng bản cũ, nơi lần
//! giữ còn ghi `held` mà kho đã trừ hay đã nhả. Trạng thái của lần giữ thì lượt đầu ngày tính lại (`reconcile.rs`).
//!
//! **Dừng hết máy chủ bản cũ trước khi nâng qua bản này.** Bản cũ không biết hai cột mới, nên lần giữ nó trừ hay nhả sau khi đã nâng vẫn đọc ra là đang giữ.
//!
//! Lần giữ thêm tổng số đã giữ, để biết khi một phần của nó nằm ở khách khác. Dòng có sẵn: tổng các dòng đang thấy.
//!
//! Khoá hoàn thêm kho: hai khách tách từ một có thể cùng dùng một khoá hoàn cho cùng một lần giữ, và khoá cũ làm lượt gộp bị từ chối. Lùi khi đã
//! có hai phiếu như vậy thì báo lỗi: khoá cũ không chứa được.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct HoldParts;

const HOLD: &str = "inventory_reservation";
const LINE: &str = "inventory_reservation_line";
const STATUS_INDEX: &str = "inventory_reservation_line_status_idx";
const RETURN_KEY: &str = "inventory_movement_key_unique";

/// Dòng sổ của chính phần này: cùng lần giữ, cùng lô.
const OWN_ENTRY: &str = "FROM inventory_entry WHERE inventory_entry.tenant_id = inventory_reservation_line.tenant_id \
     AND inventory_entry.source_id = inventory_reservation_line.reservation_id \
     AND inventory_entry.lot_id = inventory_reservation_line.lot_id";

impl Migration for HoldParts {
    fn name(&self) -> &'static str {
        "m0002_hold_parts"
    }

    fn up(&self, plan: &mut Plan) {
        for column in [
            schema::string_len("status", 16).default("held"),
            schema::timestamp_with_time_zone_null("expires_at"),
        ] {
            plan.alter_table(Alter::table(LINE).add_column(column));
        }
        plan.sql(format!(
            "UPDATE inventory_reservation_line SET \
             expires_at = (SELECT expires_at FROM inventory_reservation \
                 WHERE inventory_reservation.tenant_id = inventory_reservation_line.tenant_id \
                 AND inventory_reservation.id = inventory_reservation_line.reservation_id), \
             status = CASE \
                 WHEN (SELECT COALESCE(SUM(reserved_delta), 0) {OWN_ENTRY}) > 0 THEN 'held' \
                 WHEN EXISTS (SELECT 1 {OWN_ENTRY} AND kind = 'sale') THEN 'committed' \
                 WHEN EXISTS (SELECT 1 {OWN_ENTRY} AND reason = 'hold_expired') THEN 'expired' \
                 ELSE 'released' END"
        ));
        plan.alter_table(Alter::table(HOLD).add_column(schema::big_integer("quantity").default(0)));
        plan.sql(
            "UPDATE inventory_reservation SET quantity = \
             (SELECT COALESCE(SUM(inventory_reservation_line.quantity), 0) FROM inventory_reservation_line \
                 WHERE inventory_reservation_line.tenant_id = inventory_reservation.tenant_id \
                 AND inventory_reservation_line.reservation_id = inventory_reservation.id)",
        );
        plan.create_index(Index::new(STATUS_INDEX).on(LINE, ["tenant_id", "status", "lot_id"]));
        plan.drop_index(RETURN_KEY, "inventory_movement");
        plan.create_index(
            Index::unique(RETURN_KEY)
                .on("inventory_movement", ["tenant_id", "hold_id", "key", "warehouse_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(RETURN_KEY, "inventory_movement");
        plan.create_index(
            Index::unique(RETURN_KEY).on("inventory_movement", ["tenant_id", "hold_id", "key"]),
        );
        plan.drop_index(STATUS_INDEX, LINE);
        plan.alter_table(Alter::table(HOLD).drop_column("quantity"));
        for column in ["expires_at", "status"] {
            plan.alter_table(Alter::table(LINE).drop_column(column));
        }
    }
}
