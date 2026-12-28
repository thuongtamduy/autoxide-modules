//! Event module phát, ghi CÙNG transaction với thay đổi nó kể. Chỉ ID, số kiện, trạng thái, số tiền: địa chỉ, số điện thoại, ghi chú không bao giờ vào event, vì event đi
//! vào nhật ký và webhook.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::{Date, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use crate::entity::{Cash, Parcel, Service, Tariff, Zone};
use crate::zones::Area;

/// A parcel, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct ParcelSnapshot {
    pub id: Uuid,
    /// The unit that sells.
    pub org_id: Uuid,
    pub order_id: Uuid,
    pub number: String,
    /// `waiting`, `ready`, `picked_up`, `in_transit`, `delivered`, `failed`, `returning`, `returned`, `lost` or `cancelled`.
    pub status: String,
    /// When that happened: it can be before the event.
    pub status_at: Timestamp,
    pub reason: Option<String>,
    /// How many deliveries failed.
    pub attempts: i64,
    /// The parcel came back (or is lost) and its order was closed.
    pub settled: bool,
    /// Name of a connected carrier.
    pub carrier: Option<String>,
    /// Code of what somebody has to look at.
    pub problem: Option<String>,
}

impl ParcelSnapshot {
    pub(crate) fn of(row: &Parcel) -> Self {
        ParcelSnapshot {
            id: row.id,
            org_id: row.org_id,
            order_id: row.order_id,
            number: row.number.clone(),
            status: row.status.clone(),
            status_at: row.status_at,
            reason: row.reason.clone(),
            attempts: row.attempts,
            settled: row.settled,
            carrier: row.carrier.clone(),
            problem: row.problem.clone(),
        }
    }
}

/// Khai một event kể trước và sau.
macro_rules! change_event {
    ($(#[$doc:meta])* $name:ident($snapshot:ty), $event:literal) => {
        $(#[$doc])*
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $name(pub Change<$snapshot>);

        impl Event for $name {
            const NAME: &'static str = $event;
        }
    };
}

change_event!(
    /// Payload of `shipping.parcel_created`.
    ParcelCreated(ParcelSnapshot),
    "shipping.parcel_created"
);
change_event!(
    /// Payload of `shipping.parcel_moved`.
    ParcelMoved(ParcelSnapshot),
    "shipping.parcel_moved"
);
change_event!(
    /// Payload of `shipping.parcel_changed`: its tracking code, size, cash to collect or booking changed.
    ParcelChanged(ParcelSnapshot),
    "shipping.parcel_changed"
);
change_event!(
    /// Payload of `shipping.parcel_problem`.
    ParcelProblem(ParcelSnapshot),
    "shipping.parcel_problem"
);

change_event!(
    /// Payload of `shipping.parcel_late`: the buyer was promised the goods before today.
    ParcelLate(ParcelSnapshot),
    "shipping.parcel_late"
);

/// Payload of `shipping.order_overdue`: the buyer was promised the goods before today, and they were not even packed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct OrderOverdue {
    pub order_id: Uuid,
    /// The unit that sells.
    pub org_id: Uuid,
    pub order_number: String,
    pub promised_by: Date,
}

impl Event for OrderOverdue {
    const NAME: &'static str = "shipping.order_overdue";
}

/// Payload of `shipping.update_undecided`: a carrier told something, and for a day it has not been certain which parcel it is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct UpdateUndecided {
    pub update_id: Uuid,
    /// The top unit: the parcel, and so its unit, is not known.
    pub org_id: Uuid,
    /// Name of the connected carrier.
    pub carrier: String,
    /// `shipping.update_undecided`, `shipping.update_handed_over`, or `shipping.tracking_code_unknown` for collected cash of a code no parcel has.
    pub problem: Option<String>,
    /// The carrier also told of collected cash, which no order has yet.
    pub cash: bool,
}

impl Event for UpdateUndecided {
    const NAME: &'static str = "shipping.update_undecided";
}

/// Cash collected for a parcel, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct CashSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub parcel_id: Uuid,
    pub order_id: Uuid,
    /// `open`, `to_record`, `recorded`, `refused` or `void`.
    pub state: String,
    pub expected_minor: i64,
    pub collected_minor: Option<i64>,
    pub currency: String,
    /// The payment of the order it became.
    pub payment_id: Option<Uuid>,
    /// Another amount, reported after `collected_minor`.
    pub also_told_minor: Option<i64>,
    /// Somebody has to look at it: the amounts differ, or it could not be recorded.
    pub odd: bool,
}

impl CashSnapshot {
    pub(crate) fn of(row: &Cash) -> Self {
        CashSnapshot {
            id: row.id,
            org_id: row.org_id,
            parcel_id: row.parcel_id,
            order_id: row.order_id,
            state: row.state.clone(),
            expected_minor: row.expected_minor,
            collected_minor: row.collected_minor,
            currency: row.currency.clone(),
            payment_id: row.payment_id,
            also_told_minor: row.other_minor,
            odd: row.odd,
        }
    }
}

change_event!(
    /// Payload of `shipping.cash_changed`.
    CashChanged(CashSnapshot),
    "shipping.cash_changed"
);

/// A way to deliver, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct ServiceSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    /// `own`, `pickup` or `carrier`.
    pub kind: String,
    pub name: String,
    pub carrier: Option<String>,
    pub live_fee: bool,
    pub max_weight_grams: Option<i64>,
    pub max_length_mm: Option<i32>,
    pub max_goods_minor: Option<i64>,
    pub active: bool,
    pub position: i32,
}

impl ServiceSnapshot {
    pub(crate) fn of(row: &Service) -> Self {
        ServiceSnapshot {
            id: row.id,
            org_id: row.org_id,
            kind: row.kind.clone(),
            name: row.name.clone(),
            carrier: row.carrier.clone(),
            live_fee: row.live_fee,
            max_weight_grams: row.max_weight_grams,
            max_length_mm: row.max_length_mm,
            max_goods_minor: row.max_goods_minor,
            active: row.active,
            position: row.position,
        }
    }
}

change_event!(
    /// Payload of `shipping.service_changed`.
    ServiceChanged(ServiceSnapshot),
    "shipping.service_changed"
);

/// What a unit says about a way to deliver of a unit above it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct SwitchSnapshot {
    pub service_id: Uuid,
    pub org_id: Uuid,
    /// `null`: nothing of its own.
    pub active: Option<bool>,
}

change_event!(
    /// Payload of `shipping.service_switched`.
    SwitchChanged(SwitchSnapshot),
    "shipping.service_switched"
);

/// A delivery zone, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct ZoneSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    /// `<province>` or `<province>/<commune>`.
    pub areas: Vec<String>,
}

impl ZoneSnapshot {
    pub(crate) fn of(row: &Zone, areas: &[Area]) -> Self {
        let code = |area: &Area| match &area.commune_code {
            Some(commune) => format!("{}/{commune}", area.province_code),
            None => area.province_code.clone(),
        };
        ZoneSnapshot {
            id: row.id,
            org_id: row.org_id,
            name: row.name.clone(),
            areas: areas.iter().map(code).collect(),
        }
    }
}

change_event!(
    /// Payload of `shipping.zone_changed`.
    ZoneChanged(ZoneSnapshot),
    "shipping.zone_changed"
);

/// A fee table, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct TariffSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub service_id: Uuid,
    pub starts_at: Timestamp,
    pub currency: String,
    /// How many lines it has.
    pub lines: usize,
}

impl TariffSnapshot {
    pub(crate) fn of(row: &Tariff, lines: usize) -> Self {
        TariffSnapshot {
            id: row.id,
            org_id: row.org_id,
            service_id: row.service_id,
            starts_at: row.starts_at,
            currency: row.currency.clone(),
            lines,
        }
    }
}

change_event!(
    /// Payload of `shipping.tariff_changed`.
    TariffChanged(TariffSnapshot),
    "shipping.tariff_changed"
);

/// Payload of `shipping.sender_changed`: no address, it is only said whether one is set.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SenderChanged(pub SenderSnapshot);

/// Where a unit sends from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct SenderSnapshot {
    pub org_id: Uuid,
    pub set: bool,
}

impl Event for SenderChanged {
    const NAME: &'static str = "shipping.sender_changed";
}

/// Khoá chủ đề của mọi event về một kiện.
pub(crate) fn parcel_subject(id: Uuid) -> Option<String> {
    Some(format!("shipping.parcel:{id}"))
}

pub(crate) fn all() -> [EventInfo; 13] {
    [
        EventInfo::of::<ParcelCreated>("A parcel was created for an order.").about_unit(),
        EventInfo::of::<ParcelMoved>("A parcel is somewhere else now.").about_unit(),
        EventInfo::of::<ParcelChanged>("A parcel was corrected or booked.").about_unit(),
        EventInfo::of::<ParcelProblem>("Somebody has to look at a parcel.").about_unit(),
        EventInfo::of::<ParcelLate>("A parcel is later than the buyer was told.").about_unit(),
        EventInfo::of::<OrderOverdue>(
            "An order is later than the buyer was told, and has no parcel.",
        )
        .about_unit(),
        EventInfo::of::<UpdateUndecided>(
            "An update of a carrier waits: it is not certain which parcel it is about.",
        )
        .about_unit(),
        EventInfo::of::<CashChanged>("Cash of a parcel was reported, recorded or checked.")
            .about_unit(),
        EventInfo::of::<ServiceChanged>("A way to deliver was added, changed or deleted.")
            .about_unit(),
        EventInfo::of::<SwitchChanged>("A unit turned a way to deliver on or off for itself.")
            .about_unit(),
        EventInfo::of::<ZoneChanged>("A delivery zone was added, changed or deleted.").about_unit(),
        EventInfo::of::<TariffChanged>("A fee table was added or deleted.").about_unit(),
        EventInfo::of::<SenderChanged>("The address a unit sends from was set or removed.")
            .about_unit(),
    ]
}
