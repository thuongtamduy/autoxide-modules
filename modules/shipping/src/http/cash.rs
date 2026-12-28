//! Tiền thu hộ và cập nhật từ hãng: hai danh sách người đối soát mở mỗi ngày.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::Deserialize;
use uuid::Uuid;

use super::views::{CashCollectionResponse, ParcelUpdateResponse};
use crate::cash::CashFilter;
use crate::entity::{cash_state, update_state};
use crate::permissions::{SHIPPING_CASH, SHIPPING_READ};
use crate::service::ShippingService;
use crate::text;
use crate::updates::UpdateFilter;

pub(super) fn routes(service: Arc<ShippingService>) -> Routes {
    routes![list_collections, get_collection, record_collection, check_collection, list_updates]
        .with_state(service)
}

/// Which collections to list. All given filters must match.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CollectionListQuery {
    /// Only those of exactly this unit.
    pub(crate) org_id: Option<Uuid>,
    /// `open`, `to_record`, `recorded`, `refused` or `void`.
    pub(crate) state: Option<String>,
    pub(crate) parcel_id: Option<Uuid>,
    /// `true`: only those somebody has to compare with the carrier.
    pub(crate) odd: Option<bool>,
}

impl CollectionListQuery {
    pub(crate) fn filter(self) -> Result<CashFilter, Error> {
        Ok(CashFilter {
            org_id: self.org_id,
            state: text::filter("state", self.state, cash_state::ALL)?,
            parcel_id: self.parcel_id,
            odd: self.odd.unwrap_or(false),
        })
    }
}

/// Which updates to list. All given filters must match.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct UpdateListQuery {
    /// Only those of exactly this unit. Updates no parcel is known for belong to the root unit.
    pub(crate) org_id: Option<Uuid>,
    /// `waiting`, `applied`, `late` or `refused`.
    pub(crate) state: Option<String>,
    pub(crate) parcel_id: Option<Uuid>,
    /// `true`: only those with a `problem`, which somebody has to look at.
    pub(crate) problem: Option<bool>,
}

impl UpdateListQuery {
    pub(crate) fn filter(self) -> Result<UpdateFilter, Error> {
        Ok(UpdateFilter {
            org_id: self.org_id,
            state: text::filter("state", self.state, update_state::ALL)?,
            parcel_id: self.parcel_id,
            problem: self.problem.unwrap_or(false),
        })
    }
}

/// Cash the courier collected.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordCashCollectionRequest {
    /// In the smallest unit of the currency; 0: the buyer paid nothing.
    #[schema(minimum = 0, example = 138000)]
    pub(crate) collected_minor: i64,
    /// When; default: now.
    pub(crate) at: Option<Timestamp>,
}

/// What came out when you compared it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckCashCollectionRequest {
    /// 1 to 500 characters; only staff sees it.
    #[schema(example = "The carrier pays the missing 5000 with the next statement.")]
    pub(crate) note: String,
}

/// List cash of parcels.
///
/// Requires `shipping.read`; its scope decides which units count. One for each parcel paid on delivery. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/collections",
    permission = "shipping.read",
    params(CollectionListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of collections.", body = Page<CashCollectionResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_collections(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<CollectionListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<CashCollectionResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let page = PageRequest::try_from(page)?;
    Ok(service.list_cash(&tenant, &principal, &query.filter()?, &page).await?.map(Into::into))
}

/// Get the cash of a parcel.
///
/// Requires `shipping.read` at the unit that sells.
#[endpoint(
    get,
    path = "/collections/{id}",
    permission = "shipping.read",
    params(("id" = Uuid, Path, description = "Id of the collection.")),
    responses(
        (status = 200, description = "The collection.", body = Data<CashCollectionResponse>, etag),
        (status = 404, description = "Nothing with this id; code `shipping.cash_not_found`.", body = Problem),
    )
)]
async fn get_collection(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CashCollectionResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let row = service.get_cash(&tenant, &principal, id).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Record the cash collected for a parcel.
///
/// Requires `shipping.cash.write` at the unit that sells. For a courier of your own, or a carrier that does not report it. It becomes a payment of the
/// order (`cod`). When the order does not take it, `state` is `refused` and `problem` says why: staff may have recorded the same cash in the order
/// already. Again with the same amount: nothing more happens, also when the payment was reversed in the order since: record it there.
#[endpoint(
    post,
    path = "/collections/{id}/record",
    permission = "shipping.cash.write",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the collection.")),
    request_body = RecordCashCollectionRequest,
    responses(
        (status = 200, description = "The collection now.", body = Data<CashCollectionResponse>),
        (status = 404, description = "Nothing with this id; code `shipping.cash_not_found`.", body = Problem),
        (status = 409, description = "The goods have not left (`shipping.wrong_status`), another amount is recorded (`shipping.cash_already_recorded`), or the order may not be paid in cash (`shipping.cash_not_allowed`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn record_collection(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<RecordCashCollectionRequest>,
) -> Result<Data<CashCollectionResponse>, Error> {
    principal.may_attempt(&SHIPPING_CASH)?;
    let (collected, at) = (input.collected_minor, input.at);
    let row = service.record_cash(&tenant, &principal, id, collected, at).await?;
    Ok(Data { data: row.into() })
}

/// Close a difference in the cash of a parcel.
///
/// Requires `shipping.cash.write` at the unit that sells and the `If-Match` header. You compared it with the carrier: it is no longer `odd`. No amount
/// changes.
#[endpoint(
    post,
    path = "/collections/{id}/check",
    permission = "shipping.cash.write",
    params(("id" = Uuid, Path, description = "Id of the collection."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    request_body = CheckCashCollectionRequest,
    responses(
        (status = 200, description = "The collection now.", body = Data<CashCollectionResponse>, etag),
        (status = 404, description = "Nothing with this id; code `shipping.cash_not_found`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn check_collection(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<CheckCashCollectionRequest>,
) -> Result<Tagged<CashCollectionResponse>, Error> {
    principal.may_attempt(&SHIPPING_CASH)?;
    let expected = if_match.required()?;
    let row = service.check_cash(&tenant, &principal, id, &input.note, expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// List what carriers and imported files said.
///
/// Requires `shipping.read`; its scope decides which units count. Look at `state=refused` after an import: those rows changed nothing. Look at
/// `problem=true` often: what a carrier told and nobody could follow, some of it about cash. Kept 60 days.
/// Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/updates",
    permission = "shipping.read",
    params(UpdateListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of updates.", body = Page<ParcelUpdateResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_updates(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<UpdateListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ParcelUpdateResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let page = PageRequest::try_from(page)?;
    Ok(service.list_updates(&tenant, &principal, &query.filter()?, &page).await?.map(Into::into))
}
