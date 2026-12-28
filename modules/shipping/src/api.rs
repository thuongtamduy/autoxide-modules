//! The contract of `shipping` for other modules (connectors to carriers, `finance`): only what is here may be used from outside
//! (`shipping::api::…`). Another module takes the trait when it starts — `context.require::<dyn shipping::api::Shipping>()?` — and is
//! registered after this one.
//!
//! **Connecting a carrier.** This repository has no connector. Write one as a module of its own that implements [`Carrier`] and hands it to the
//! kernel, once, in its `start`. Register it **before** `shipping` (a connector does not depend on it), so that the address for the messages of the
//! carrier is served:
//!
//! ```text
//! context.contribute::<dyn shipping::api::Carrier>(Arc::new(MyCarrier { … }))?;
//! ```
//!
//! A tenant whose plan leaves the connector out is not offered its fees any more; parcels it booked before still go on. The connector checks no plan.
//!
//! The account of the shop at the carrier (keys, secrets) belongs to the connector, as settings of the tenant. This module never sees it. It never
//! holds money of buyers either: cash on delivery stays between the carrier and the shop, only what was collected is written down.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{InboundAnswer, InboundRequest, InboundWebhook};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Most ids per call.
pub const MAX_IDS: usize = 200;

/// Reads parcels.
// `#[async_trait]` (kernel re-export): Rust chưa gọi được `async fn` của trait qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Shipping: Send + Sync {
    /// The parcels of the orders `order_ids` (at most [`MAX_IDS`]), oldest first. Permissions are not looked at.
    async fn parcels(
        &self,
        tenant: &TenantContext,
        order_ids: &[Uuid],
    ) -> Result<Vec<ParcelInfo>, Error>;
}

/// A parcel. No name, address or phone number: those are in the order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParcelInfo {
    pub id: Uuid,
    pub number: String,
    pub org_id: Uuid,
    pub order_id: Uuid,
    pub status: ParcelStatus,
    pub carrier: Option<String>,
    pub tracking_code: Option<String>,
    pub currency: Currency,
    /// Cash to collect, and what was reported as collected.
    pub cash_minor: i64,
    pub collected_minor: Option<i64>,
    pub picked_up_at: Option<Timestamp>,
    pub delivered_at: Option<Timestamp>,
}

/// Where a parcel is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParcelStatus {
    /// Packed or being packed; the shop still has it.
    Waiting,
    /// The buyer can fetch it at the shop.
    Ready,
    /// The carrier has it.
    PickedUp,
    /// On its way to the buyer.
    InTransit,
    Delivered,
    /// An attempt to deliver failed; another may follow.
    Failed,
    /// On its way back to the shop.
    Returning,
    /// Back at the shop.
    Returned,
    Lost,
    /// Never left.
    Cancelled,
}

impl ParcelStatus {
    /// Every status.
    pub const ALL: [ParcelStatus; 10] = [
        ParcelStatus::Waiting,
        ParcelStatus::Ready,
        ParcelStatus::PickedUp,
        ParcelStatus::InTransit,
        ParcelStatus::Delivered,
        ParcelStatus::Failed,
        ParcelStatus::Returning,
        ParcelStatus::Returned,
        ParcelStatus::Lost,
        ParcelStatus::Cancelled,
    ];

    /// `waiting`, `ready`, `picked_up`, `in_transit`, `delivered`, `failed`, `returning`, `returned`, `lost` or `cancelled`.
    pub fn as_str(self) -> &'static str {
        match self {
            ParcelStatus::Waiting => "waiting",
            ParcelStatus::Ready => "ready",
            ParcelStatus::PickedUp => "picked_up",
            ParcelStatus::InTransit => "in_transit",
            ParcelStatus::Delivered => "delivered",
            ParcelStatus::Failed => "failed",
            ParcelStatus::Returning => "returning",
            ParcelStatus::Returned => "returned",
            ParcelStatus::Lost => "lost",
            ParcelStatus::Cancelled => "cancelled",
        }
    }

    /// Reads what [`as_str`](Self::as_str) wrote; `None`: something else.
    pub fn parse(raw: &str) -> Option<Self> {
        ParcelStatus::ALL.into_iter().find(|one| one.as_str() == raw)
    }
}

/// A connector to a carrier.
///
/// Called outside any transaction. A call that may have reached the carrier without an answer is repeated with the same `parcel_id`: make that id
/// the carrier's own idempotency reference, so that a parcel is never booked twice.
///
/// Errors: a validation error or a conflict of your own means the carrier says no, and is shown to staff as it is; anything else (no answer, a
/// server error) means nobody knows, and the call is repeated later. A call is given up after 20 seconds.
#[autoxide_kernel::async_trait]
pub trait Carrier: Send + Sync {
    /// Its name, such as `ghn`: 1 to 32 lower-case letters, digits and `_`. Parcels keep it; never change it. A name that is taken, or not a name,
    /// is an error when the server starts.
    fn name(&self) -> &'static str;

    /// Shown to buyers.
    fn title(&self) -> &'static str;

    /// Whether the shop `org_id` can send with it now (an account is set up).
    async fn ready(&self, tenant: &TenantContext, org_id: OrgId) -> Result<bool, Error>;

    /// What it costs to send `parcel`; `None`: this service does not go there. Buyers wait for the answer: be quick, it is given up after a few
    /// seconds.
    async fn quote(
        &self,
        tenant: &TenantContext,
        parcel: QuoteRequest<'_>,
    ) -> Result<Option<CarrierQuote>, Error>;

    /// Books a parcel. The same `parcel_id` again: the same booking.
    async fn book(
        &self,
        tenant: &TenantContext,
        parcel: BookRequest<'_>,
    ) -> Result<CarrierBooking, Error>;

    /// The booking you have for `booking.parcel_id`; `None`: there is none. Makes none. Asked when the answer of [`book`](Self::book) was lost and the
    /// goods have left in the meantime: its updates and cash can only be matched by the tracking code.
    async fn find(
        &self,
        tenant: &TenantContext,
        booking: BookingRef<'_>,
    ) -> Result<Option<CarrierBooking>, Error>;

    /// Cancels a booking before the parcel is picked up. Also when you never answered [`book`](Self::book): the reference is then missing, so look
    /// it up by `parcel_id`; nothing booked under it: `Ok`; it is then asked a second time a few minutes later, for a booking that was still on its way. Already cancelled: `Ok`. Already picked up: a conflict of your own.
    async fn cancel(&self, tenant: &TenantContext, booking: BookingRef<'_>) -> Result<(), Error>;

    /// The label to print. It shows the name and address of the buyer: it is kept a few days for printing again, then deleted.
    async fn label(
        &self,
        tenant: &TenantContext,
        booking: BookingRef<'_>,
    ) -> Result<CarrierLabel, Error>;

    /// The address the carrier sends its messages to, with its limits; `None`: this carrier sends none. The kernel gives every tenant its own
    /// (`GET /api/v1/shipping/carriers`), and keeps it working through splits and merges. The path is `/api/v1/shipping/webhooks/<name>` and the
    /// connection `shipping.connection.<name>`, or the server does not start:
    ///
    /// ```
    /// use autoxide_kernel::inbound::InboundWebhook;
    ///
    /// const MESSAGES: InboundWebhook = InboundWebhook::new(
    ///     "shipping.connection.ghn",
    ///     "/api/v1/shipping/webhooks/ghn",
    ///     "Paste into the page of the carrier, under Webhooks.",
    /// );
    /// ```
    fn webhook(&self) -> Option<InboundWebhook> {
        None
    }

    /// Whether `message` is genuine for `tenant`. **Check its signature on the raw body, in constant time
    /// ([`constant_time_eq`](autoxide_kernel::secret::constant_time_eq)), with the secret of `tenant`:** the address alone proves nothing. Asked for
    /// one tenant after another after a split or a merge: say [`Refused`](MessageCheck::Refused) for one it is not from. Changes nothing. An `Err`
    /// makes the carrier send it again.
    async fn check_message(
        &self,
        _tenant: &TenantContext,
        _message: &InboundRequest,
    ) -> Result<MessageCheck, Error> {
        Ok(MessageCheck::Refused)
    }

    /// The updates in a message that was checked; none is fine (a test message). Only reads `message`: no network, no database.
    fn read_message(&self, _message: &InboundRequest) -> Result<Vec<CarrierUpdate>, Error> {
        Ok(Vec::new())
    }

    /// What to answer when the message was taken, now or before, in the words the carrier expects (some send again until they read exactly that).
    /// The status must be 2xx and the body at most 4 KiB; anything else is a fault of the connector, and the carrier gets a server error.
    /// No personal data: it is kept for a month.
    fn answer(&self, _message: &InboundRequest) -> InboundAnswer {
        InboundAnswer::json(200, r#"{"received":true}"#)
    }

    /// What to answer to a message nobody accepted, for a carrier that expects its own wording even then. `None`: `401 inbound.refused`.
    fn refusal(&self) -> Option<InboundAnswer> {
        None
    }
}

/// What [`Carrier::check_message`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MessageCheck {
    /// From the account of this tenant: [`Carrier::read_message`] follows.
    Genuine,
    /// From the account of this tenant, with nothing to read (a handshake, a test ping): the answer.
    Answer(InboundAnswer),
    /// Not from the account of this tenant, or it has none.
    Refused,
}

/// The size of a parcel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ParcelSize {
    /// What it weighs; 0 when the shop does not know.
    pub weight_grams: i64,
    pub length_mm: Option<i32>,
    pub width_mm: Option<i32>,
    pub height_mm: Option<i32>,
}

/// Where the parcel is collected: the sender address of the shop. Its `Debug` output hides it.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParcelSender {
    pub name: String,
    pub phone: String,
    pub country: String,
    pub province_code: String,
    pub province_name: String,
    pub commune_code: String,
    pub commune_name: String,
    pub line: String,
}

impl std::fmt::Debug for ParcelSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParcelSender").finish_non_exhaustive()
    }
}

/// What to price.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct QuoteRequest<'a> {
    pub org_id: OrgId,
    /// The service of the carrier the shop chose ([`BookRequest::service`]).
    pub service: Option<&'a str>,
    /// `None`: the shop did not say where it sends from.
    pub from: Option<&'a ParcelSender>,
    pub to_province_code: &'a str,
    pub to_commune_code: Option<&'a str>,
    pub size: ParcelSize,
    pub currency: Currency,
    /// What the goods cost.
    pub goods_minor: i64,
}

/// What it costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CarrierQuote {
    /// What the buyer pays, tax included, in the currency asked for.
    pub fee_minor: i64,
    pub days: Option<(i32, i32)>,
}

impl CarrierQuote {
    pub fn new(fee_minor: i64) -> Self {
        CarrierQuote { fee_minor, days: None }
    }

    /// The buyer gets it in `fewest` to `most` days.
    #[must_use]
    pub fn within_days(mut self, fewest: i32, most: i32) -> Self {
        self.days = Some((fewest, most));
        self
    }
}

/// A parcel to book. The name, phone number and address of the buyer are in `to`, for the delivery only: log none of it.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct BookRequest<'a> {
    pub parcel_id: Uuid,
    /// The number of the parcel, to print on it.
    pub number: &'a str,
    pub org_id: OrgId,
    /// The code of the carrier's service, as the shop typed it in its way to deliver.
    pub service: Option<&'a str>,
    pub from: &'a ParcelSender,
    pub to: &'a orders::api::ShipTo,
    pub size: ParcelSize,
    pub goods: &'a [ParcelGoods],
    pub currency: Currency,
    /// What the goods cost, for the declared value.
    pub goods_minor: i64,
    /// Cash to collect from the buyer; 0: none. When the same parcel is asked for again, it is the amount of the first time.
    pub cash_minor: i64,
}

/// Something in a parcel.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParcelGoods {
    pub sku: String,
    pub name: String,
    pub quantity: i64,
}

/// A booking the carrier accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CarrierBooking {
    /// The code buyers follow the parcel with, 1 to 100 characters. Unique at the carrier.
    pub tracking_code: String,
    /// The carrier's own id when it is another one, at most 100 characters.
    pub reference: Option<String>,
}

impl CarrierBooking {
    pub fn new(tracking_code: impl Into<String>) -> Self {
        CarrierBooking { tracking_code: tracking_code.into(), reference: None }
    }

    #[must_use]
    pub fn with_reference(mut self, reference: impl Into<String>) -> Self {
        self.reference = Some(reference.into());
        self
    }
}

/// Names a booking.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct BookingRef<'a> {
    pub parcel_id: Uuid,
    pub org_id: OrgId,
    pub tracking_code: Option<&'a str>,
    pub reference: Option<&'a str>,
}

/// A label.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CarrierLabel {
    /// `application/pdf`, `image/png` or `text/plain` (a printer language).
    pub content_type: &'static str,
    pub content: Vec<u8>,
}

impl CarrierLabel {
    pub fn new(content_type: &'static str, content: Vec<u8>) -> Self {
        CarrierLabel { content_type, content }
    }
}

impl std::fmt::Debug for CarrierLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CarrierLabel").field("bytes", &self.content.len()).finish_non_exhaustive()
    }
}

/// What the carrier says about a parcel. It may come twice, and in any order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CarrierUpdate {
    /// Names this one message, 1 to 200 characters: the carrier's own id of it, or a hash of its content. The same id, code, status and
    /// cash again changes nothing; the same id with another status or sum is another message. Empty or too long: a hash of the content is used.
    pub event_id: String,
    pub tracking_code: String,
    /// `None`: only the cash is told. [`Waiting`](ParcelStatus::Waiting), [`Ready`](ParcelStatus::Ready) and [`Cancelled`](ParcelStatus::Cancelled) change
    /// nothing: cancelling is up to the shop.
    pub status: Option<ParcelStatus>,
    /// When it happened, not when it was sent: the day of a delivery decides its tax rates. Except for a delivery, an update older than what is known
    /// goes to the journey and changes nothing. A carrier that only tells the day: the end of that day (a time to come counts as now), never its start,
    /// which may be before the parcel was made. Older than 58 days: a person has to decide. When the carrier gave one code to two parcels, one after
    /// the other, this time tells which of them the update is about.
    pub at: Timestamp,
    /// Why a delivery failed: one of the reasons of `POST /api/v1/shipping/parcels/{id}/status`; anything else becomes `other`.
    pub reason: Option<String>,
    /// Name of a depot or an area, at most 200 characters. Buyers see it, so never a person or a phone number.
    pub place: Option<String>,
    /// The cash taken from the buyer, all of it: the first amount above 0 becomes a payment of the order, another one later waits for a person. 0 counts
    /// only once the parcel is delivered. Below 0 or above 999 999 999 999 999: a person is told that the amount cannot be read.
    pub collected_minor: Option<i64>,
}

impl CarrierUpdate {
    pub fn new(
        event_id: impl Into<String>,
        tracking_code: impl Into<String>,
        status: ParcelStatus,
        at: Timestamp,
    ) -> Self {
        CarrierUpdate {
            event_id: event_id.into(),
            tracking_code: tracking_code.into(),
            status: Some(status),
            at,
            reason: None,
            place: None,
            collected_minor: None,
        }
    }

    /// The carrier only tells what it collected.
    pub fn cash(
        event_id: impl Into<String>,
        tracking_code: impl Into<String>,
        collected_minor: i64,
        at: Timestamp,
    ) -> Self {
        CarrierUpdate {
            event_id: event_id.into(),
            tracking_code: tracking_code.into(),
            status: None,
            at,
            reason: None,
            place: None,
            collected_minor: Some(collected_minor),
        }
    }

    #[must_use]
    pub fn because(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    #[must_use]
    pub fn at_place(mut self, place: impl Into<String>) -> Self {
        self.place = Some(place.into());
        self
    }

    #[must_use]
    pub fn collected(mut self, minor: i64) -> Self {
        self.collected_minor = Some(minor);
        self
    }
}
