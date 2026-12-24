//! Event của giá nâng cao. `catalog.price_changed` (giá niêm yết) ở `events.rs` của module.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

/// A price set apart from the list price, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PricePlanSnapshot {
    pub id: Uuid,
    /// Unit of the organization tree where it applies, with the units below.
    pub org_id: Uuid,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    /// The price list whose buyers get it; `null`: everyone.
    pub price_list_id: Option<Uuid>,
    /// ISO 4217 code.
    pub currency: String,
    /// In the smallest unit of the currency.
    pub amount_minor: i64,
    pub tax_included: bool,
    pub temporary: bool,
    pub starts_at: Timestamp,
    pub ends_at: Option<Timestamp>,
    /// `scheduled`, `active`, `ended` or `cancelled` (before it started).
    pub state: String,
}

/// Payload of `catalog.price_plan_changed`: the price `before` (absent: just planned) and `after`; look at `after.state`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PricePlanChanged(pub Change<PricePlanSnapshot>);

impl Event for PricePlanChanged {
    const NAME: &'static str = "catalog.price_plan_changed";
}

/// A price list, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PriceListSnapshot {
    /// Unit of the organization tree that may use it, with the units below.
    pub org_id: Uuid,
    pub name: String,
    /// `false`: nobody gets its prices.
    pub active: bool,
}

/// Payload of `catalog.price_list_created`: `after` is the new price list.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PriceListCreated(pub Change<PriceListSnapshot>);

impl Event for PriceListCreated {
    const NAME: &'static str = "catalog.price_list_created";
}

/// Payload of `catalog.price_list_updated`: the price list `before` and `after` the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PriceListUpdated(pub Change<PriceListSnapshot>);

impl Event for PriceListUpdated {
    const NAME: &'static str = "catalog.price_list_updated";
}

/// Payload of `catalog.price_list_deleted`: `before` is the deleted price list.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PriceListDeleted(pub Change<PriceListSnapshot>);

impl Event for PriceListDeleted {
    const NAME: &'static str = "catalog.price_list_deleted";
}

pub(crate) fn all() -> [EventInfo; 4] {
    [
        EventInfo::of::<PricePlanChanged>(
            "A planned, store or price list price was set, started, ended or was cancelled.",
        )
        .about_unit(),
        EventInfo::of::<PriceListCreated>("A price list was created.").about_unit(),
        EventInfo::of::<PriceListUpdated>("A price list was changed.").about_unit(),
        EventInfo::of::<PriceListDeleted>("A price list was deleted.").about_unit(),
    ]
}
