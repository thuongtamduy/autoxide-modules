//! Kiện hàng cho nhân viên, và số liệu giao hàng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    Download, NoStore, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::views::{FullParcelResponse, ParcelResponse, ParcelStepResponse};
use crate::api::ParcelStatus;
use crate::files::midnight;
use crate::find::Stats;
use crate::moves::Right;
use crate::parcels::{NewParcel, ParcelChange, ParcelFilter, Size};
use crate::permissions::{SHIPPING_LABELS, SHIPPING_READ, SHIPPING_WRITE};
use crate::said::Said;
use crate::service::{ShippingService, Who, day_of};
use crate::text::{self, NOTE_MAX};

pub(super) fn routes(service: Arc<ShippingService>) -> Routes {
    routes![
        list_parcels,
        create_parcel,
        get_parcel,
        update_parcel,
        list_parcel_history,
        record_parcel_status,
        cancel_parcel,
        close_parcel,
        book_parcel,
        retry_parcel,
        get_parcel_label,
        get_stats
    ]
    .with_state(service)
}

/// Which parcels to list. All given filters must match.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ParcelListQuery {
    /// Only those of exactly this unit.
    pub(crate) org_id: Option<Uuid>,
    pub(crate) order_id: Option<Uuid>,
    /// `waiting`, `ready`, `picked_up`, `in_transit`, `delivered`, `failed`, `returning`, `returned`, `lost` or `cancelled`.
    pub(crate) status: Option<String>,
    /// Name of a connected carrier.
    pub(crate) carrier: Option<String>,
    /// A whole tracking code or order number.
    pub(crate) code: Option<String>,
    /// `true`: only those with a `problem`.
    pub(crate) problem: Option<bool>,
    /// `true`: only those that came back or are lost, and nobody said yet whether the goods can be sold again.
    pub(crate) unsettled: Option<bool>,
    /// Made at this moment or later.
    pub(crate) from: Option<Timestamp>,
    /// Made before this moment.
    pub(crate) to: Option<Timestamp>,
}

impl ParcelListQuery {
    pub(crate) fn filter(self) -> Result<ParcelFilter, Error> {
        let all = ParcelStatus::ALL.map(ParcelStatus::as_str);
        Ok(ParcelFilter {
            org_id: self.org_id,
            order_id: self.order_id,
            status: text::filter("status", self.status, &all)?,
            carrier: self.carrier,
            code: self.code,
            problem: self.problem.unwrap_or(false),
            unsettled: self.unsettled.unwrap_or(false),
            from: self.from,
            to: self.to,
        })
    }
}

/// A parcel for an order: the whole order goes in one parcel.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateParcelRequest {
    /// An order the shop accepted (`confirmed`, `preparing` or already `shipped`).
    order_id: Uuid,
    /// Another way to deliver than the buyer chose; it must be turned on at the unit that sells. The buyer pays what was agreed.
    service_id: Option<Uuid>,
    /// Who brings it, when no carrier is connected; at most 100 characters. The buyer sees it.
    carrier_name: Option<String>,
    /// When you booked it at the carrier yourself; at most 100 characters. With a connected carrier nothing is booked then.
    tracking_code: Option<String>,
    /// As packed. Omitted: the weight of the goods in the catalog.
    #[schema(minimum = 1)]
    weight_grams: Option<i64>,
    #[schema(minimum = 1)]
    length_mm: Option<i32>,
    #[schema(minimum = 1)]
    width_mm: Option<i32>,
    #[schema(minimum = 1)]
    height_mm: Option<i32>,
    /// At most 1000 characters; only staff sees it. Do not write personal data here.
    note: Option<String>,
}

impl From<CreateParcelRequest> for NewParcel {
    fn from(input: CreateParcelRequest) -> Self {
        NewParcel {
            order_id: input.order_id,
            service_id: input.service_id,
            carrier_name: input.carrier_name,
            tracking_code: input.tracking_code,
            size: Size {
                weight_grams: input.weight_grams,
                length_mm: input.length_mm,
                width_mm: input.width_mm,
                height_mm: input.height_mm,
            },
            note: input.note,
        }
    }
}

/// What to correct; what is omitted stays. An empty text removes it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateParcelRequest {
    pub(crate) carrier_name: Option<String>,
    pub(crate) tracking_code: Option<String>,
    #[schema(minimum = 1)]
    pub(crate) weight_grams: Option<i64>,
    #[schema(minimum = 1)]
    pub(crate) length_mm: Option<i32>,
    #[schema(minimum = 1)]
    pub(crate) width_mm: Option<i32>,
    #[schema(minimum = 1)]
    pub(crate) height_mm: Option<i32>,
    /// What the connected carrier collects from the buyer now, after you changed it at the carrier: this module cannot change it there.
    #[schema(minimum = 0)]
    pub(crate) carrier_cash_minor: Option<i64>,
    /// `true`: the carrier has the address the order has now, after you changed it at the carrier (`problem` was `shipping.address_changed`).
    pub(crate) carrier_has_address: Option<bool>,
    /// At most 1000 characters; only staff sees it.
    pub(crate) note: Option<String>,
}

impl From<UpdateParcelRequest> for ParcelChange {
    fn from(input: UpdateParcelRequest) -> Self {
        ParcelChange {
            carrier_name: input.carrier_name.map(Some),
            tracking_code: input.tracking_code.map(Some),
            size: Size {
                weight_grams: input.weight_grams,
                length_mm: input.length_mm,
                width_mm: input.width_mm,
                height_mm: input.height_mm,
            },
            asked_minor: input.carrier_cash_minor,
            address_told: input.carrier_has_address.unwrap_or(false),
            note: input.note.map(Some),
        }
    }
}

/// Where a parcel is now.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordParcelStatusRequest {
    /// `ready` (only when the buyer fetches it), `picked_up`, `in_transit`, `delivered`, `failed`, `returning`, `returned` or `lost`. Steps in between can
    /// be left out.
    #[schema(example = "delivered")]
    pub(crate) status: String,
    /// When it happened; default: now. The day of a delivery decides its tax rates, so send it when you record it late. More than 7 days ago needs
    /// `orders.deliveries.backdate` too.
    pub(crate) at: Option<Timestamp>,
    /// Required for `failed`: `recipient_absent`, `cannot_contact`, `wrong_address`, `recipient_refused`, `rescheduled`, `damaged` or `other`. The buyer
    /// sees it.
    pub(crate) reason: Option<String>,
    /// At most 1000 characters; only staff sees it.
    pub(crate) note: Option<String>,
    /// For `delivered`: the cash collected from the buyer. It becomes a payment of the order. Needs `shipping.cash.write` too. Not for AI agents:
    /// they record it in the collection, where a person approves it.
    #[schema(minimum = 0)]
    pub(crate) collected_minor: Option<i64>,
    /// Required for `returned` and `lost`: whether the goods can be sold again. The order is then closed, and what the buyer paid has to be given back.
    /// Send it for a parcel the carrier already reported as `returned` or `lost`, too.
    pub(crate) restock: Option<bool>,
}

impl From<RecordParcelStatusRequest> for Said {
    fn from(input: RecordParcelStatusRequest) -> Self {
        Said {
            status: input.status,
            at: input.at,
            reason: input.reason,
            note: input.note,
            collected_minor: input.collected_minor,
            restock: input.restock,
        }
    }
}

/// Why a parcel is not sent.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CancelParcelRequest {
    /// At most 1000 characters; only staff sees it.
    pub(crate) note: Option<String>,
    /// `true`: you cancelled it at the carrier yourself, so the carrier is not asked. Default `false`.
    pub(crate) cancelled_at_carrier: Option<bool>,
}

/// How a parcel nothing can bring back in line was dealt with.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloseParcelRequest {
    /// What was done, 1 to 1000 characters; only staff sees it. Do not write personal data here.
    pub(crate) note: String,
}

/// Which parcels to count.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct StatsQuery {
    /// Only those of exactly this unit.
    pub(crate) org_id: Option<Uuid>,
    /// Made on this day (in Vietnam) or later. Default: 29 days before `to`.
    pub(crate) from: Option<Date>,
    /// Made on this day (in Vietnam) or earlier. Default: today.
    pub(crate) to: Option<Date>,
}

/// How deliveries went.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DeliveryStatsResponse {
    pub from: Date,
    pub to: Date,
    /// Parcels made in that time, by the status they have now.
    pub by_status: Vec<ParcelStatusCountResponse>,
    pub delivered: i64,
    /// Came back or were lost.
    pub undelivered: i64,
    /// `undelivered` out of `delivered` and `undelivered`, in hundredths of a percent: 125 is 1.25%. `null`: none ended yet.
    pub undelivered_basis_points: Option<i64>,
    /// Failed attempts of all of them together.
    pub failed_attempts: i64,
    /// From the moment the goods left to the delivery, in minutes. Parcels fetched at the shop do not count. `null`: none was delivered yet.
    pub average_delivery_minutes: Option<i64>,
}

/// How many parcels have a status.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ParcelStatusCountResponse {
    pub status: String,
    pub count: i64,
}

/// Phần chung của REST và tool.
pub(crate) async fn stats(
    service: &ShippingService,
    tenant: &TenantContext,
    principal: &Principal,
    query: StatsQuery,
) -> Result<DeliveryStatsResponse, Error> {
    let to = query.to.unwrap_or_else(|| day_of(Timestamp::now()));
    let out = || {
        let wrong = FieldError::new(
            "from",
            "range",
            "must not be after `to`, nor more than 366 days before it",
        );
        Error::validation(vec![wrong])
    };
    let from = query.from.or_else(|| to.checked_add_days(-29)).ok_or_else(out)?;
    if from > to || from.checked_add_days(366).is_none_or(|last| last < to) {
        return Err(out());
    }
    let start = midnight(from).ok_or_else(out)?;
    let end = to.checked_add_days(1).and_then(midnight).ok_or_else(out)?;
    let stats: Stats = service.stats(tenant, principal, query.org_id, start, end).await?;
    Ok(DeliveryStatsResponse {
        from,
        to,
        undelivered_basis_points: stats.undelivered_basis_points(),
        delivered: stats.delivered,
        undelivered: stats.undelivered,
        failed_attempts: stats.failed_attempts,
        average_delivery_minutes: stats.average_minutes,
        by_status: stats
            .by_status
            .into_iter()
            .map(|(status, count)| ParcelStatusCountResponse { status, count })
            .collect(),
    })
}

/// Ghi chú của lệnh huỷ, đã kiểm.
pub(crate) fn cancel_note(input: &CancelParcelRequest) -> Result<Option<String>, Error> {
    let mut problems = Vec::new();
    let note = text::note("note", input.note.as_deref(), NOTE_MAX, &mut problems);
    text::finish(problems)?;
    Ok(note)
}

/// List parcels.
///
/// Requires `shipping.read`; its scope decides which units count. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/parcels",
    permission = "shipping.read",
    params(ParcelListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of parcels.", body = Page<ParcelResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_parcels(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ParcelListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ParcelResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let page = PageRequest::try_from(page)?;
    let page = service.list_parcels(&tenant, &principal, &query.filter()?, &page).await?;
    Ok(page.map(Into::into))
}

/// Pack an order.
///
/// Requires `shipping.write` at the unit that sells. Makes one parcel with everything in the order; for a way to deliver of a connected carrier it is
/// also booked there (`booking` says how that went). The goods leave the warehouse later, when the parcel is picked up. Again for the same order: the
/// same parcel.
#[endpoint(
    post,
    path = "/parcels",
    permission = "shipping.write",
    request_body = CreateParcelRequest,
    responses(
        (status = 201, description = "The parcel.", body = Data<FullParcelResponse>),
        (status = 404, description = "No such order (`shipping.order_not_found`) or way to deliver (`shipping.service_not_found`).", body = Problem),
        (status = 409, description = "The order is not accepted yet or already over (`shipping.order_not_ready`), waits for the money of the buyer (`shipping.order_not_paid`), may not be paid in cash (`shipping.cash_not_allowed`), has no goods to send (`shipping.nothing_to_send`), already has another parcel (`shipping.parcel_exists`), the way to deliver the buyer chose is gone (`shipping.service_gone`), the shop cannot use the carrier of the one you chose (`shipping.carrier_not_available`), or the tracking code is taken (`shipping.tracking_code_taken`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_parcel(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateParcelRequest>,
) -> Result<Created<FullParcelResponse>, Error> {
    principal.may_attempt(&SHIPPING_WRITE)?;
    let view = service.create_parcel(&tenant, &principal, &input.into()).await?;
    Ok(Created::new(format!("/shipping/parcels/{}", view.parcel.id), view.into()))
}

/// Get a parcel.
///
/// Requires `shipping.read` at the unit that sells.
#[endpoint(
    get,
    path = "/parcels/{id}",
    permission = "shipping.read",
    params(("id" = Uuid, Path, description = "Id of the parcel.")),
    responses(
        (status = 200, description = "The parcel.", body = Data<FullParcelResponse>, etag),
        (status = 404, description = "No parcel with this id; code `shipping.parcel_not_found`.", body = Problem),
    )
)]
async fn get_parcel(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<FullParcelResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let view = service.get_parcel(&tenant, &principal, id).await?;
    Ok(Tagged { version: view.parcel.updated_at, data: view.into() })
}

/// Correct a parcel.
///
/// Requires `shipping.write` at the unit that sells and the `If-Match` header. Once a connected carrier booked it, or was
/// asked and has not said, only `carrier_cash_minor`, `carrier_has_address` and the note can change. A tracking code somebody typed can be corrected
/// or removed (an empty text), and so can the size of that parcel.
#[endpoint(
    patch,
    path = "/parcels/{id}",
    permission = "shipping.write",
    params(("id" = Uuid, Path, description = "Id of the parcel."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateParcelRequest,
    responses(
        (status = 200, description = "The parcel after the change.", body = Data<FullParcelResponse>, etag),
        (status = 404, description = "No parcel with this id; code `shipping.parcel_not_found`.", body = Problem),
        (status = 409, description = "It is over (`shipping.wrong_status`), booked (`shipping.parcel_booked`), or the tracking code is taken (`shipping.tracking_code_taken`).", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_parcel(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateParcelRequest>,
) -> Result<Tagged<FullParcelResponse>, Error> {
    principal.may_attempt(&SHIPPING_WRITE)?;
    let expected = if_match.required()?;
    let view = service.change_parcel(&tenant, &principal, id, &input.into(), expected).await?;
    Ok(Tagged { version: view.parcel.updated_at, data: view.into() })
}

/// List the journey of a parcel.
///
/// Requires `shipping.read` at the unit that sells. In the order it was recorded, newest first unless `order=asc`. Nothing in it is ever changed or
/// deleted, except that notes are removed 90 days after the parcel is closed.
#[endpoint(
    get,
    path = "/parcels/{id}/history",
    permission = "shipping.read",
    params(("id" = Uuid, Path, description = "Id of the parcel."), PageQuery),
    responses(
        (status = 200, description = "One page of steps.", body = Page<ParcelStepResponse>),
        (status = 404, description = "No parcel with this id; code `shipping.parcel_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_parcel_history(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ParcelStepResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let page = PageRequest::try_from(page)?;
    Ok(service.list_history(&tenant, &principal, id, &page).await?.map(Into::into))
}

/// Record where a parcel is.
///
/// Requires `shipping.write` at the unit that sells. The order follows: when the goods leave they are taken out of the warehouse, a delivery makes the
/// tax of that day final, goods that come back close the order. When the order cannot follow (not paid, not in stock), nothing is recorded and the
/// answer says why. Again with the same status: nothing more
/// happens; `failed` again without the same `at` is another attempt that failed.
#[endpoint(
    post,
    path = "/parcels/{id}/status",
    permission = "shipping.write",
    params(("id" = Uuid, Path, description = "Id of the parcel.")),
    request_body = RecordParcelStatusRequest,
    responses(
        (status = 200, description = "The parcel now.", body = Data<ParcelResponse>),
        (status = 403, description = "The day is too long ago for you, or you may not record cash (`permission_denied`); an AI agent sent `collected_minor` (`shipping.cash_needs_person`).", body = Problem),
        (status = 404, description = "No parcel with this id; code `shipping.parcel_not_found`.", body = Problem),
        (status = 409, description = "Not possible from where it is (`shipping.wrong_status`), another step is being recorded (`shipping.parcel_busy`), its order was cancelled (`shipping.order_cancelled`) or may not be paid in cash (`shipping.cash_not_allowed`), or an `orders.…` code: the order cannot follow.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn record_parcel_status(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<RecordParcelStatusRequest>,
) -> Result<Data<ParcelResponse>, Error> {
    principal.may_attempt(&SHIPPING_WRITE)?;
    let parcel = service.record_status(&tenant, &principal, id, &input.into()).await?;
    Ok(Data { data: parcel.into() })
}

/// Cancel a parcel that has not left.
///
/// Requires `shipping.write` at the unit that sells. The order stays: make another parcel, or cancel the order. A booking at a connected carrier is
/// cancelled there first; while it does not answer, `booking` is `to_cancel` and the parcel follows by itself. Again: nothing more happens.
#[endpoint(
    post,
    path = "/parcels/{id}/cancel",
    permission = "shipping.write",
    params(("id" = Uuid, Path, description = "Id of the parcel.")),
    request_body = CancelParcelRequest,
    responses(
        (status = 200, description = "The parcel now.", body = Data<ParcelResponse>),
        (status = 404, description = "No parcel with this id; code `shipping.parcel_not_found`.", body = Problem),
        (status = 409, description = "It already left (`shipping.wrong_status`), another step is being recorded (`shipping.parcel_busy`), somebody booked it on the page of the carrier (`shipping.booked_by_hand`), it was booked with another account (`shipping.booked_elsewhere`), the carrier is not connected any more (`shipping.carrier_not_available`), or the carrier refused, with its own code.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn cancel_parcel(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CancelParcelRequest>,
) -> Result<Data<ParcelResponse>, Error> {
    principal.may_attempt(&SHIPPING_WRITE)?;
    let note = cancel_note(&input)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &SHIPPING_WRITE));
    let outside = input.cancelled_at_carrier.unwrap_or(false);
    let parcel = service.cancel_parcel(&tenant, &who, right, id, note.as_deref(), outside).await?;
    Ok(Data { data: parcel.into() })
}

/// Book a parcel again.
///
/// Requires `shipping.write` at the unit that sells. After the carrier refused it (`booking` is `refused`) and you corrected what it did not like.
#[endpoint(
    post,
    path = "/parcels/{id}/book",
    permission = "shipping.write",
    params(("id" = Uuid, Path, description = "Id of the parcel.")),
    responses(
        (status = 200, description = "The parcel now; `booking` says how it went.", body = Data<ParcelResponse>),
        (status = 404, description = "No parcel with this id; code `shipping.parcel_not_found`.", body = Problem),
        (status = 409, description = "Nothing to book (`shipping.wrong_status`, `shipping.carrier_not_available`), no sender address (`shipping.sender_missing`), it was booked with another account (`shipping.booked_elsewhere`), or the carrier refused, with its own code.", body = Problem),
    )
)]
async fn book_parcel(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ParcelResponse>, Error> {
    principal.may_attempt(&SHIPPING_WRITE)?;
    Ok(Data { data: service.book_again(&tenant, &principal, id).await?.into() })
}

/// Bring the order of a parcel up to date.
///
/// Requires `shipping.write` at the unit that sells. For a parcel with a `problem`, once you removed its cause. Nothing to do: nothing happens.
#[endpoint(
    post,
    path = "/parcels/{id}/retry",
    permission = "shipping.write",
    params(("id" = Uuid, Path, description = "Id of the parcel.")),
    responses(
        (status = 200, description = "The parcel now.", body = Data<ParcelResponse>),
        (status = 404, description = "No parcel with this id; code `shipping.parcel_not_found`.", body = Problem),
        (status = 409, description = "The order still cannot follow: an `orders.…` code, or `shipping.order_cancelled`.", body = Problem),
        (status = 422, description = "The order does not take the moment the carrier told; see `errors`. Record the delivery in the order with the right one.", body = Problem),
    )
)]
async fn retry_parcel(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ParcelResponse>, Error> {
    principal.may_attempt(&SHIPPING_WRITE)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &SHIPPING_WRITE));
    Ok(Data { data: service.retry(&tenant, &who, right, id).await?.into() })
}

/// Close a parcel that ended where its order did not.
///
/// Requires `shipping.write` at the unit that sells. For a parcel that was delivered although its order was cancelled (`problem` is
/// `shipping.order_cancelled`), or that is over here while the carrier took or delivered it (`shipping.carrier_disagrees`), once you dealt with it: the
/// buyer keeps and pays the goods, or somebody brought them back. Only the `problem` goes away; correct the stock and the money yourself. For goods
/// that came back you can record `returned` instead. Again: nothing more happens.
#[endpoint(
    post,
    path = "/parcels/{id}/close",
    permission = "shipping.write",
    params(("id" = Uuid, Path, description = "Id of the parcel.")),
    request_body = CloseParcelRequest,
    responses(
        (status = 200, description = "The parcel now.", body = Data<ParcelResponse>),
        (status = 404, description = "No parcel with this id; code `shipping.parcel_not_found`.", body = Problem),
        (status = 409, description = "The parcel can still go on, or its `problem` is another one (`shipping.wrong_status`): use `…/retry` or `…/status`.", body = Problem),
        (status = 422, description = "The note is missing or too long; see `errors`.", body = Problem),
    )
)]
async fn close_parcel(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CloseParcelRequest>,
) -> Result<Data<ParcelResponse>, Error> {
    principal.may_attempt(&SHIPPING_WRITE)?;
    Ok(Data { data: service.close_parcel(&tenant, &principal, id, &input.note).await?.into() })
}

/// How to get a label.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct LabelQuery {
    /// `true`: ask the carrier again, even when the label is still kept (it changed something on its side).
    again: Option<bool>,
}

/// Get the label of a parcel.
///
/// Requires `shipping.labels.read` at the unit that sells: it shows the name, phone number and address of the buyer. The carrier is asked once; the
/// label is then kept for 3 days, or until the goods leave, for printing again, also when the carrier does not answer. Every request is in the log of personal data reads.
#[endpoint(
    get,
    path = "/parcels/{id}/label",
    permission = "shipping.labels.read",
    params(("id" = Uuid, Path, description = "Id of the parcel."), LabelQuery),
    responses(
        (status = 200, description = "The label: a PDF, a PNG picture or a text for a label printer.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 404, description = "No parcel with this id; code `shipping.parcel_not_found`.", body = Problem),
        (status = 409, description = "No connected carrier booked it (`shipping.no_label`), it was booked with another account (`shipping.booked_elsewhere`), or the carrier refused, with its own code.", body = Problem),
        (status = 503, description = "The carrier did not answer; code `shipping.carrier_unavailable`.", body = Problem),
    )
)]
async fn get_parcel_label(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<LabelQuery>,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&SHIPPING_LABELS)?;
    let again = query.again.unwrap_or(false);
    let (label, name) = service.label(&tenant, &principal, id, again).await?;
    Ok(NoStore(Download::new(label.content, label.content_type, name)))
}

/// Get how deliveries went.
///
/// Requires `shipping.read`; its scope decides which units count.
#[endpoint(
    get,
    path = "/stats",
    permission = "shipping.read",
    params(StatsQuery),
    responses(
        (status = 200, description = "The numbers.", body = Data<DeliveryStatsResponse>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn get_stats(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<StatsQuery>,
) -> Result<Data<DeliveryStatsResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    Ok(Data { data: stats(&service, &tenant, &principal, query).await? })
}
