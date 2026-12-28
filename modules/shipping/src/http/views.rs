//! Kiểu trả ra của kiện, hành trình, cập nhật, tiền thu hộ. Phần của người mua là kiểu riêng: không ghi chú, không điều đang vướng, không ai làm.

use autoxide_kernel::http::Schema;
use autoxide_kernel::time::{Date, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::entity::{Cash, History, Parcel, ParcelLine, Update};
use crate::own::Journey;
use crate::parcels::ParcelView;
use crate::updates::NOT_AN_AMOUNT;

/// A parcel, without the goods in it. It has no name or address: read the order for those.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ParcelResponse {
    pub id: Uuid,
    #[schema(example = "DH261226-0042-1")]
    pub number: String,
    /// The unit that sells.
    pub org_id: Uuid,
    pub order_id: Uuid,
    #[schema(example = "DH261226-0042")]
    pub order_number: String,
    /// `own`, `pickup` or `carrier`.
    pub kind: String,
    pub service_id: Option<Uuid>,
    pub service_name: String,
    /// Name of the connected carrier.
    pub carrier: Option<String>,
    /// Shown to the buyer.
    pub carrier_name: Option<String>,
    pub tracking_code: Option<String>,
    /// At the carrier: `none` (nothing to book), `to_book` and `to_cancel` (asked, no answer yet: it is asked again by itself), `booked`, `refused` (see
    /// `problem`), `cancelled`, or `elsewhere` (booked with the account the shop had before it was split off or merged).
    pub booking: String,
    /// `waiting`, `ready`, `picked_up`, `in_transit`, `delivered`, `failed`, `returning`, `returned`, `lost` or `cancelled`.
    pub status: String,
    /// When that happened.
    pub status_at: Timestamp,
    /// Why the last delivery failed.
    pub reason: Option<String>,
    /// How many deliveries failed.
    pub attempts: i64,
    /// `returned` or `lost`, and somebody said whether the goods can be sold again: the order was closed. `false` for such a parcel: do that next.
    pub settled: bool,
    /// Code of what somebody has to look at: mostly the order did not follow the parcel. `POST …/retry` tries again.
    pub problem: Option<String>,
    pub weight_grams: i64,
    pub length_mm: Option<i32>,
    pub width_mm: Option<i32>,
    pub height_mm: Option<i32>,
    pub province_code: Option<String>,
    pub commune_code: Option<String>,
    pub currency: String,
    pub goods_minor: i64,
    /// Cash to collect from the buyer: what the order still owes.
    pub cash_minor: i64,
    /// Cash the connected carrier was asked to collect. Another amount than `cash_minor`: `problem` is `shipping.cash_changed`. `null`: no carrier was
    /// asked.
    pub carrier_cash_minor: Option<i64>,
    /// The buyer was told to expect it between these days.
    pub expected_from: Option<Date>,
    pub expected_to: Option<Date>,
    /// Only staff sees it.
    pub note: Option<String>,
    pub picked_up_at: Option<Timestamp>,
    pub delivered_at: Option<Timestamp>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Version of the parcel: send it as `If-Match`.
    pub version: String,
}

impl From<Parcel> for ParcelResponse {
    fn from(row: Parcel) -> Self {
        ParcelResponse {
            version: version_string(row.updated_at),
            id: row.id,
            number: row.number,
            org_id: row.org_id,
            order_id: row.order_id,
            order_number: row.order_number,
            kind: row.kind,
            service_id: row.service_id,
            service_name: row.service_name,
            carrier: row.carrier,
            carrier_name: row.carrier_name,
            tracking_code: row.tracking_code,
            booking: row.booking,
            status: row.status,
            status_at: row.status_at,
            reason: row.reason,
            attempts: row.attempts,
            settled: row.settled,
            problem: row.problem,
            weight_grams: row.weight_grams,
            length_mm: row.length_mm,
            width_mm: row.width_mm,
            height_mm: row.height_mm,
            province_code: row.province_code,
            commune_code: row.commune_code,
            currency: row.currency,
            goods_minor: row.goods_minor,
            cash_minor: row.cash_minor,
            carrier_cash_minor: row.asked_minor,
            expected_from: row.expected_from,
            expected_to: row.expected_to,
            note: row.note,
            picked_up_at: row.picked_up_at,
            delivered_at: row.delivered_at,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// Something in a parcel.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ParcelLineResponse {
    /// The part of the order it is.
    pub part_id: Uuid,
    pub variant_id: Option<Uuid>,
    pub sku: String,
    pub name: String,
    pub quantity: i64,
}

impl From<ParcelLine> for ParcelLineResponse {
    fn from(row: ParcelLine) -> Self {
        ParcelLineResponse {
            part_id: row.part_id,
            variant_id: row.variant_id,
            sku: row.sku,
            name: row.name,
            quantity: row.quantity,
        }
    }
}

/// A parcel with the goods in it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FullParcelResponse {
    #[serde(flatten)]
    pub parcel: ParcelResponse,
    pub lines: Vec<ParcelLineResponse>,
}

impl From<ParcelView> for FullParcelResponse {
    fn from(view: ParcelView) -> Self {
        FullParcelResponse {
            parcel: view.parcel.into(),
            lines: view.lines.into_iter().map(Into::into).collect(),
        }
    }
}

/// A step of the journey of a parcel.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ParcelStepResponse {
    pub id: Uuid,
    pub status: String,
    /// `false`: this was told late, after something newer, so it did not change the status of the parcel.
    pub moved: bool,
    pub reason: Option<String>,
    pub place: Option<String>,
    /// Only staff sees it.
    pub note: Option<String>,
    pub happened_at: Timestamp,
    pub recorded_at: Timestamp,
    /// The account that recorded it; `null`: a carrier, the server, or a deleted account.
    pub recorded_by: Option<Uuid>,
    /// `user`, `agent`, `system`, `carrier`…
    pub recorded_by_kind: String,
}

impl From<History> for ParcelStepResponse {
    fn from(row: History) -> Self {
        ParcelStepResponse {
            id: row.id,
            status: row.status,
            moved: row.moved,
            reason: row.reason,
            place: row.place,
            note: row.note,
            happened_at: row.happened_at,
            recorded_at: row.created_at,
            recorded_by: row.created_by,
            recorded_by_kind: row.created_by_kind,
        }
    }
}

/// Something a carrier said, or a row of an imported file.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ParcelUpdateResponse {
    pub id: Uuid,
    pub org_id: Uuid,
    /// Name of the carrier, or `import`.
    pub source: String,
    /// `null`: no parcel has its tracking code yet, or it is not certain which one it is about (see `problem`).
    pub parcel_id: Option<Uuid>,
    pub tracking_code: String,
    /// `null`: it only told what was collected.
    pub status: Option<String>,
    pub happened_at: Timestamp,
    pub reason: Option<String>,
    pub place: Option<String>,
    /// `null`: it told no amount, or one that cannot be true (`amount_unreadable`).
    pub collected_minor: Option<i64>,
    /// The carrier told an amount that cannot be true (below 0, or far too large): ask it what it collected.
    pub amount_unreadable: bool,
    /// `waiting`, `applied`, `late` (older than what was known: only added to the journey) or `refused` (see `problem`).
    pub state: String,
    pub problem: Option<String>,
    pub received_at: Timestamp,
    pub done_at: Option<Timestamp>,
}

impl From<Update> for ParcelUpdateResponse {
    fn from(row: Update) -> Self {
        ParcelUpdateResponse {
            id: row.id,
            org_id: row.org_id,
            source: row.source,
            parcel_id: row.parcel_id,
            tracking_code: row.tracking_key,
            status: row.status,
            happened_at: row.happened_at,
            reason: row.reason,
            place: row.place,
            collected_minor: row.collected_minor.filter(|sum| *sum != NOT_AN_AMOUNT),
            amount_unreadable: row.collected_minor == Some(NOT_AN_AMOUNT),
            state: row.state,
            problem: row.problem,
            received_at: row.created_at,
            done_at: row.done_at,
        }
    }
}

/// Cash of a parcel. This server only writes it down: the money is with the courier or carrier until they hand it to the shop.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CashCollectionResponse {
    pub id: Uuid,
    pub org_id: Uuid,
    pub parcel_id: Uuid,
    pub parcel_number: String,
    pub order_id: Uuid,
    /// `open` (nobody said yet), `to_record` (being recorded in the order), `recorded` (a payment of the order), `refused` (the order did not take it, see
    /// `problem`) or `void` (nothing to collect any more).
    pub state: String,
    pub currency: String,
    pub expected_minor: i64,
    pub collected_minor: Option<i64>,
    pub collected_at: Option<Timestamp>,
    /// The payment of the order it became.
    pub payment_id: Option<Uuid>,
    pub problem: Option<String>,
    /// Another amount the carrier told after `collected_minor`.
    pub also_told_minor: Option<i64>,
    /// Somebody has to compare it with the carrier: the amounts differ, two were reported, or it could not be recorded.
    pub odd: bool,
    pub checked_by: Option<Uuid>,
    pub checked_at: Option<Timestamp>,
    pub check_note: Option<String>,
    pub updated_at: Timestamp,
    /// Version of the collection: send it as `If-Match`.
    pub version: String,
}

impl From<Cash> for CashCollectionResponse {
    fn from(row: Cash) -> Self {
        CashCollectionResponse {
            version: version_string(row.updated_at),
            id: row.id,
            org_id: row.org_id,
            parcel_id: row.parcel_id,
            parcel_number: row.parcel_number,
            order_id: row.order_id,
            state: row.state,
            currency: row.currency,
            expected_minor: row.expected_minor,
            collected_minor: row.collected_minor,
            collected_at: row.collected_at,
            also_told_minor: row.other_minor,
            payment_id: row.payment_id,
            problem: row.problem,
            odd: row.odd,
            checked_by: row.checked_by,
            checked_at: row.checked_at,
            check_note: row.check_note,
            updated_at: row.updated_at,
        }
    }
}

/// The parcels of your order.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MyParcelsResponse {
    pub order_id: Uuid,
    pub order_number: String,
    /// You get the goods between these days (in Vietnam), as you were told before you ordered. `null`: nothing was said.
    pub promised_from: Option<Date>,
    pub promised_by: Option<Date>,
    /// Empty: nothing was packed yet.
    pub parcels: Vec<MyParcelResponse>,
}

/// A parcel, as its buyer sees it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MyParcelResponse {
    pub number: String,
    pub service_name: String,
    /// The buyer fetches it at the shop.
    pub pickup: bool,
    pub carrier_name: Option<String>,
    pub tracking_code: Option<String>,
    /// `waiting`, `ready`, `picked_up`, `in_transit`, `delivered`, `failed`, `returning`, `returned`, `lost` or `cancelled`.
    pub status: String,
    pub status_at: Timestamp,
    pub reason: Option<String>,
    /// Expect it between these days.
    pub expected_from: Option<Date>,
    pub expected_to: Option<Date>,
    /// Cash to have ready.
    pub cash_minor: i64,
    pub currency: String,
    pub delivered_at: Option<Timestamp>,
    /// What happened, oldest first.
    pub steps: Vec<MyParcelStepResponse>,
}

/// A step, as the buyer sees it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MyParcelStepResponse {
    pub status: String,
    pub at: Timestamp,
    /// Why a delivery failed: `recipient_absent`, `cannot_contact`, `wrong_address`, `recipient_refused`, `rescheduled`, `damaged` or `other`.
    pub reason: Option<String>,
    pub place: Option<String>,
}

impl From<Journey> for MyParcelResponse {
    fn from(journey: Journey) -> Self {
        let row = journey.parcel;
        MyParcelResponse {
            number: row.number,
            service_name: row.service_name,
            pickup: row.kind == crate::entity::kind::PICKUP,
            carrier_name: row.carrier_name,
            tracking_code: row.tracking_code,
            status: row.status,
            status_at: row.status_at,
            reason: row.reason,
            expected_from: row.expected_from,
            expected_to: row.expected_to,
            cash_minor: row.cash_minor,
            currency: row.currency,
            delivered_at: row.delivered_at,
            steps: journey
                .steps
                .into_iter()
                .map(|step| MyParcelStepResponse {
                    status: step.status,
                    at: step.happened_at,
                    reason: step.reason,
                    place: step.place,
                })
                .collect(),
        }
    }
}
