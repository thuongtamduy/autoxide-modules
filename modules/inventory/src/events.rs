//! Event module phát, ghi CÙNG transaction với thay đổi nó kể. Chỉ ID và con số: tên hàng, ghi chú, đơn giá không vào event.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::entity::{Count, Purchase, Reservation, Stock, Supplier, Transfer, Warehouse};

/// A warehouse, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct WarehouseSnapshot {
    pub id: Uuid,
    /// Unit of the organization tree it belongs to.
    pub org_id: Uuid,
    pub code: String,
    pub active: bool,
    pub priority: i32,
    /// `own_unit`, `units_below` or `everyone`: which units may sell from it.
    pub serves: String,
    pub allow_backorder: bool,
    /// Grows with every change: ignore what tells an earlier one than you have seen.
    pub updated_at: Timestamp,
}

impl WarehouseSnapshot {
    pub(crate) fn of(row: &Warehouse) -> Self {
        WarehouseSnapshot {
            id: row.id,
            org_id: row.org_id,
            code: row.code.clone(),
            active: row.active,
            priority: row.priority,
            serves: row.serves.clone(),
            allow_backorder: row.allow_backorder,
            updated_at: row.updated_at,
        }
    }
}

/// Payload of `inventory.warehouse_changed`: the warehouse `before` and `after`; one side is missing when it was added or deleted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct WarehouseChanged(pub Change<WarehouseSnapshot>);

impl Event for WarehouseChanged {
    const NAME: &'static str = "inventory.warehouse_changed";
}

/// The stock of one variant in one warehouse after a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct StockSnapshot {
    /// Unit of the warehouse.
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    pub variant_id: Uuid,
    /// Grows with every line of the ledger of this stock: ignore an event with a lower one than you have seen.
    pub sequence: i64,
    /// Goods in the warehouse, expired lots included.
    pub on_hand: i64,
    /// Held for orders.
    pub reserved: i64,
    /// What may still be sold: goods that have not expired, minus what is held. Below zero when more was promised than is there.
    pub available: i64,
    /// `in_stock`, `low_stock` or `out_of_stock`.
    pub level: String,
}

impl StockSnapshot {
    pub(crate) fn of(row: &Stock, available: i64) -> Self {
        StockSnapshot {
            org_id: row.org_id,
            warehouse_id: row.warehouse_id,
            variant_id: row.variant_id,
            sequence: row.sequence,
            on_hand: row.on_hand,
            reserved: row.reserved,
            available,
            level: row.level.clone(),
        }
    }
}

/// Payload of `inventory.stock_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct StockChanged(pub StockSnapshot);

impl Event for StockChanged {
    const NAME: &'static str = "inventory.stock_changed";
}

/// Payload of `inventory.stock_low`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct StockLow(pub StockSnapshot);

impl Event for StockLow {
    const NAME: &'static str = "inventory.stock_low";
}

/// Payload of `inventory.stock_out`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct StockOut(pub StockSnapshot);

impl Event for StockOut {
    const NAME: &'static str = "inventory.stock_out";
}

/// Payload of `inventory.stock_back`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct StockBack(pub StockSnapshot);

impl Event for StockBack {
    const NAME: &'static str = "inventory.stock_back";
}

/// Whether a warehouse has a variant, as [`StateRestated`] tells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct RestatedStock {
    /// Unit of the warehouse.
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    pub variant_id: Uuid,
    /// Like the one of `inventory.stock_out`: ignore this entry when you have seen a higher one.
    pub sequence: i64,
    /// `in_stock`, `low_stock` or `out_of_stock`.
    pub level: String,
}

impl RestatedStock {
    pub(crate) fn of(row: &Stock) -> Self {
        RestatedStock {
            org_id: row.org_id,
            warehouse_id: row.warehouse_id,
            variant_id: row.variant_id,
            sequence: row.sequence,
            level: row.level.clone(),
        }
    }
}

/// Payload of `inventory.state_restated`: some warehouses, or some stocks, as they are now. Nothing changed. For a module that keeps
/// its own copy and may have missed earlier events.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct StateRestated {
    pub warehouses: Vec<WarehouseSnapshot>,
    pub stocks: Vec<RestatedStock>,
}

impl Event for StateRestated {
    const NAME: &'static str = "inventory.state_restated";
}

/// When a variant is low in a warehouse, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct StockSettingsSnapshot {
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    pub variant_id: Uuid,
    pub low_threshold: Option<i64>,
    /// `null`: as the warehouse says.
    pub allow_backorder: Option<bool>,
    pub reorder_to: Option<i64>,
    pub min_days_left: Option<i32>,
    pub location: Option<String>,
}

impl StockSettingsSnapshot {
    pub(crate) fn of(row: &Stock) -> Self {
        StockSettingsSnapshot {
            org_id: row.org_id,
            warehouse_id: row.warehouse_id,
            variant_id: row.variant_id,
            low_threshold: row.low_threshold,
            allow_backorder: row.allow_backorder,
            reorder_to: row.reorder_to,
            min_days_left: row.min_days_left,
            location: row.location.clone(),
        }
    }
}

/// Payload of `inventory.stock_settings_changed`: the settings `before` and `after`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct StockSettingsChanged(pub Change<StockSettingsSnapshot>);

impl Event for StockSettingsChanged {
    const NAME: &'static str = "inventory.stock_settings_changed";
}

/// A receipt, an issue, a correction or a return.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct MovementSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    /// `receipt`, `issue`, `adjustment`, `return`, `count` (a row of an imported stock count) or `cost` (what goods cost was set; the
    /// quantities did not change).
    pub kind: String,
    pub reason: String,
    pub lines: i64,
}

/// Payload of `inventory.movement_posted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MovementPosted(pub MovementSnapshot);

impl Event for MovementPosted {
    const NAME: &'static str = "inventory.movement_posted";
}

/// Goods held for an order, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct HoldSnapshot {
    pub id: Uuid,
    /// The unit that sells.
    pub org_id: Uuid,
    /// The module that holds, such as `orders`; `api` when it was made over REST or MCP.
    pub module: String,
    /// The key it gave.
    pub key: String,
    /// `held`, `committed`, `released` or `expired`.
    pub status: String,
}

impl HoldSnapshot {
    pub(crate) fn of(row: &Reservation) -> Self {
        HoldSnapshot {
            id: row.id,
            org_id: row.org_id,
            module: row.owner.clone(),
            key: row.key.clone(),
            status: row.status.clone(),
        }
    }
}

/// Payload of `inventory.hold_changed`: the hold `before` and `after`; `before` is missing when it was just made.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct HoldChanged(pub Change<HoldSnapshot>);

impl Event for HoldChanged {
    const NAME: &'static str = "inventory.hold_changed";
}

/// Goods on their way from one warehouse to another, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct TransferSnapshot {
    pub id: Uuid,
    /// Unit of the warehouse the goods leave.
    pub org_id: Uuid,
    pub from_warehouse_id: Uuid,
    pub to_warehouse_id: Uuid,
    /// `in_transit`, `received`, `cancelled` or `handed_over` (they stay in a warehouse of another tenant).
    pub status: String,
    /// It was received with less or more than was sent, and nobody said yet where the difference is.
    pub discrepancy: bool,
}

impl TransferSnapshot {
    pub(crate) fn of(row: &Transfer) -> Self {
        TransferSnapshot {
            id: row.id,
            org_id: row.org_id,
            from_warehouse_id: row.from_warehouse_id,
            to_warehouse_id: row.to_warehouse_id,
            status: row.status.clone(),
            discrepancy: row.discrepancy,
        }
    }
}

/// Payload of `inventory.transfer_changed`: the transfer `before` and `after`; `before` is missing when it was just sent.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TransferChanged(pub Change<TransferSnapshot>);

impl Event for TransferChanged {
    const NAME: &'static str = "inventory.transfer_changed";
}

/// A stock count, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct CountSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    /// `open`, `posted` or `cancelled`.
    pub status: String,
}

impl CountSnapshot {
    pub(crate) fn of(row: &Count) -> Self {
        CountSnapshot {
            id: row.id,
            org_id: row.org_id,
            warehouse_id: row.warehouse_id,
            status: row.status.clone(),
        }
    }
}

/// Payload of `inventory.count_changed`: the count `before` and `after`; `before` is missing when it was just started.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CountChanged(pub Change<CountSnapshot>);

impl Event for CountChanged {
    const NAME: &'static str = "inventory.count_changed";
}

/// A supplier, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct SupplierSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub code: String,
    pub active: bool,
}

impl SupplierSnapshot {
    pub(crate) fn of(row: &Supplier) -> Self {
        SupplierSnapshot {
            id: row.id,
            org_id: row.org_id,
            code: row.code.clone(),
            active: row.active,
        }
    }
}

/// Payload of `inventory.supplier_changed`: the supplier `before` and `after`; `before` is missing when it was added.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupplierChanged(pub Change<SupplierSnapshot>);

impl Event for SupplierChanged {
    const NAME: &'static str = "inventory.supplier_changed";
}

/// A purchase, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct PurchaseSnapshot {
    pub id: Uuid,
    /// Unit of the warehouse.
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    pub supplier_id: Option<Uuid>,
    /// `open`, `received`, `closed` or `cancelled`.
    pub status: String,
}

impl PurchaseSnapshot {
    pub(crate) fn of(row: &Purchase) -> Self {
        PurchaseSnapshot {
            id: row.id,
            org_id: row.org_id,
            warehouse_id: row.warehouse_id,
            supplier_id: row.supplier_id,
            status: row.status.clone(),
        }
    }
}

/// Payload of `inventory.purchase_changed`: the purchase `before` and `after`; `before` is missing when it was just made.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PurchaseChanged(pub Change<PurchaseSnapshot>);

impl Event for PurchaseChanged {
    const NAME: &'static str = "inventory.purchase_changed";
}

/// Payload of `inventory.serials_changed`. The numbers themselves are not in it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SerialsChanged {
    /// Unit of the warehouse.
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    pub variant_id: Uuid,
    /// `registered`, `removed` (a number written by mistake) or `picked` (for an order).
    pub what: String,
    /// How many pieces.
    pub pieces: i64,
}

impl Event for SerialsChanged {
    const NAME: &'static str = "inventory.serials_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<WarehouseChanged>("A warehouse was added, changed or deleted.")
            .about_unit(),
        EventInfo::of::<StockChanged>(
            "The stock of a variant in a warehouse changed: goods came in, went out, were held or let go.",
        )
        .about_unit(),
        EventInfo::of::<StockLow>(
            "A variant reached the threshold set for it in a warehouse: little is left.",
        )
        .about_unit(),
        EventInfo::of::<StockOut>("Nothing of a variant is left to sell in a warehouse.")
            .about_unit(),
        EventInfo::of::<StockBack>("A variant that was out of stock in a warehouse can be sold again.")
            .about_unit(),
        EventInfo::of::<StateRestated>(
            "Warehouses and stocks as they are now, told again for modules that keep their own copy. Nothing changed.",
        )
        .about_tenant(),
        EventInfo::of::<StockSettingsChanged>(
            "The settings of a variant in a warehouse changed: when it is low, how many to order, whether it may be sold before it arrives, how \
             many days it must still keep, where it lies.",
        )
        .about_unit(),
        EventInfo::of::<MovementPosted>(
            "Goods were received, issued, corrected by hand, returned, or counted in a file, or what they cost was set. The lines are in the \
             stock ledger.",
        )
        .about_unit(),
        EventInfo::of::<HoldChanged>(
            "Goods were held for an order, let go, taken out for it, or the time of the hold ran out.",
        )
        .about_unit(),
        EventInfo::of::<TransferChanged>(
            "Goods were sent from one warehouse to another, received there, or taken back, or what was missing was settled.",
        )
        .about_unit(),
        EventInfo::of::<CountChanged>("A stock count was started, posted or cancelled.")
            .about_unit(),
        EventInfo::of::<SupplierChanged>("A supplier was added or changed.").about_unit(),
        EventInfo::of::<PurchaseChanged>(
            "Goods were ordered from a supplier, some or all of them arrived, or the rest is no longer expected.",
        )
        .about_unit(),
        EventInfo::of::<SerialsChanged>(
            "Serial numbers of goods in a warehouse were recorded, removed, or picked for an order.",
        )
        .about_unit(),
    ]
}
