//! Vùng giao và nơi gửi hàng.

use std::sync::Arc;

use autoxide_address::api::AddressInput;
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::entity::Sender;
use crate::permissions::{SHIPPING_MANAGE, SHIPPING_READ};
use crate::senders::{SenderInput, SenderView};
use crate::service::ShippingService;
use crate::zones::{Area, ZoneInput, ZoneView};

pub(super) fn routes(service: Arc<ShippingService>) -> Routes {
    routes![list_zones, create_zone, get_zone, update_zone, delete_zone, get_sender, set_sender]
        .with_state(service)
}

/// A province, or one commune of it.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveryArea {
    /// Code of `GET /address/provinces`.
    #[schema(example = "01")]
    pub province_code: String,
    /// Omitted: the whole province.
    #[schema(example = "00004")]
    pub commune_code: Option<String>,
}

impl From<Area> for DeliveryArea {
    fn from(area: Area) -> Self {
        DeliveryArea { province_code: area.province_code, commune_code: area.commune_code }
    }
}

/// A delivery zone.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DeliveryZoneResponse {
    pub id: Uuid,
    pub org_id: Uuid,
    #[schema(example = "Nội thành")]
    pub name: String,
    pub areas: Vec<DeliveryArea>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Version of the zone: the `ETag` of the REST responses, without quotes.
    pub version: String,
}

impl From<ZoneView> for DeliveryZoneResponse {
    fn from(view: ZoneView) -> Self {
        DeliveryZoneResponse {
            version: version_string(view.zone.updated_at),
            id: view.zone.id,
            org_id: view.zone.org_id,
            name: view.zone.name,
            areas: view.areas.into_iter().map(Into::into).collect(),
            created_at: view.zone.created_at,
            updated_at: view.zone.updated_at,
        }
    }
}

/// Everything about a zone except its unit.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveryZoneRequest {
    /// Buyers see it on the page about delivery; at most 200 characters.
    #[schema(example = "Nội thành")]
    name: String,
    /// 1 to 1000 provinces and communes in force today.
    #[schema(inline, min_items = 1, max_items = 1000)]
    areas: Vec<DeliveryArea>,
}

impl From<DeliveryZoneRequest> for ZoneInput {
    fn from(input: DeliveryZoneRequest) -> Self {
        let area = |area: DeliveryArea| Area {
            province_code: area.province_code,
            commune_code: area.commune_code,
        };
        ZoneInput { name: input.name, areas: input.areas.into_iter().map(area).collect() }
    }
}

/// A new zone.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateDeliveryZoneRequest {
    /// Unit of the organization tree; omitted: your only unit. It cannot be changed later.
    pub(crate) org_id: Option<Uuid>,
    #[schema(inline)]
    pub(crate) zone: DeliveryZoneRequest,
}

/// The zone as it should be; it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateDeliveryZoneRequest {
    #[schema(inline)]
    pub(crate) zone: DeliveryZoneRequest,
}

/// Which zones to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ZoneListQuery {
    /// Only those of exactly this unit of the organization tree.
    org_id: Option<Uuid>,
}

/// Where goods are sent from.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SenderAddressResponse {
    /// The unit that set it.
    pub org_id: Uuid,
    pub name: String,
    pub phone: String,
    pub country: String,
    pub province_code: String,
    pub province_name: String,
    pub commune_code: String,
    pub commune_name: String,
    pub line: String,
}

impl From<Sender> for SenderAddressResponse {
    fn from(row: Sender) -> Self {
        SenderAddressResponse {
            org_id: row.org_id,
            name: row.name,
            phone: row.phone,
            country: row.country,
            province_code: row.province_code,
            province_name: row.province_name,
            commune_code: row.commune_code,
            commune_name: row.commune_name,
            line: row.line,
        }
    }
}

/// The sender address of a unit.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ParcelSenderResponse {
    pub org_id: Uuid,
    /// What this unit set; `null`: it uses the one of the nearest unit above.
    pub own: Option<SenderAddressResponse>,
    /// The one in use; `null`: none, so nothing can be booked with a carrier.
    pub effective: Option<SenderAddressResponse>,
    /// Version of `own`: the `ETag` of the REST responses, without quotes.
    pub version: String,
}

impl From<SenderView> for ParcelSenderResponse {
    fn from(view: SenderView) -> Self {
        ParcelSenderResponse {
            version: version_string(view.version()),
            org_id: view.org_id,
            own: view.own.map(Into::into),
            effective: view.effective.map(Into::into),
        }
    }
}

/// Where the carrier collects the parcels.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ParcelSenderRequest {
    /// Name of the shop, as printed on the parcel; at most 200 characters.
    name: String,
    /// The number the carrier calls.
    #[schema(example = "0912 345 678")]
    phone: String,
    #[schema(example = "01")]
    province_code: String,
    #[schema(example = "00004")]
    commune_code: String,
    /// House number, street, village; 1 to 300 characters.
    #[schema(example = "12 Trang Tien")]
    line: String,
}

impl From<ParcelSenderRequest> for SenderInput {
    fn from(input: ParcelSenderRequest) -> Self {
        let codes = (input.province_code, input.commune_code);
        SenderInput {
            name: input.name,
            phone: input.phone,
            address: AddressInput::new("VN", codes.0, codes.1, input.line),
        }
    }
}

/// The sender address as it should be.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetParcelSenderRequest {
    /// `null` or omitted: nothing of its own, use the one of the nearest unit above.
    #[schema(inline)]
    pub(crate) sender: Option<ParcelSenderRequest>,
}

/// List delivery zones.
///
/// Requires `shipping.read`; its scope decides which units count. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/zones",
    permission = "shipping.read",
    params(ZoneListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of zones.", body = Page<DeliveryZoneResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_zones(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ZoneListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<DeliveryZoneResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let page = PageRequest::try_from(page)?;
    let page = service.list_zones(&tenant, &principal, query.org_id, &page).await?;
    Ok(page.map(Into::into))
}

/// Add a delivery zone.
///
/// Requires `shipping.manage` at its unit. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/zones",
    permission = "shipping.manage",
    request_body = CreateDeliveryZoneRequest,
    responses(
        (status = 201, description = "Created.", body = Data<DeliveryZoneResponse>),
        (status = 409, description = "The unit has too many; code `shipping.too_many_zones`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_zone(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateDeliveryZoneRequest>,
) -> Result<Created<DeliveryZoneResponse>, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    let (org, zone) = (input.org_id, input.zone.into());
    let view = service.create_zone(&tenant, &principal, org, zone).await?;
    Ok(Created::new(format!("/shipping/zones/{}", view.zone.id), view.into()))
}

/// Get a delivery zone.
///
/// Requires `shipping.read` at its unit.
#[endpoint(
    get,
    path = "/zones/{id}",
    permission = "shipping.read",
    params(("id" = Uuid, Path, description = "Id of the zone.")),
    responses(
        (status = 200, description = "The zone.", body = Data<DeliveryZoneResponse>, etag),
        (status = 404, description = "No zone with this id; code `shipping.zone_not_found`.", body = Problem),
    )
)]
async fn get_zone(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<DeliveryZoneResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let view = service.get_zone(&tenant, &principal, id).await?;
    Ok(Tagged { version: view.zone.updated_at, data: view.into() })
}

/// Change a delivery zone.
///
/// Requires `shipping.manage` at its unit and the `If-Match` header. Every fee table that uses the zone follows at once. Orders already placed keep
/// their fee.
#[endpoint(
    put,
    path = "/zones/{id}",
    permission = "shipping.manage",
    params(("id" = Uuid, Path, description = "Id of the zone."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateDeliveryZoneRequest,
    responses(
        (status = 200, description = "The zone after the change.", body = Data<DeliveryZoneResponse>, etag),
        (status = 404, description = "No zone with this id; code `shipping.zone_not_found`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_zone(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateDeliveryZoneRequest>,
) -> Result<Tagged<DeliveryZoneResponse>, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    let expected = if_match.required()?;
    let zone = input.zone.into();
    let view = service.update_zone(&tenant, &principal, id, zone, expected).await?;
    Ok(Tagged { version: view.zone.updated_at, data: view.into() })
}

/// Delete a delivery zone.
///
/// Requires `shipping.manage` at its unit and the `If-Match` header.
#[endpoint(
    delete,
    path = "/zones/{id}",
    permission = "shipping.manage",
    params(("id" = Uuid, Path, description = "Id of the zone."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No zone with this id; code `shipping.zone_not_found`.", body = Problem),
        (status = 409, description = "A fee table uses it; code `shipping.zone_in_use`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_zone(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    let expected = if_match.required()?;
    service.delete_zone(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// Get where a unit sends goods from.
///
/// Requires `shipping.read` at the unit.
#[endpoint(
    get,
    path = "/senders/{org_id}",
    permission = "shipping.read",
    params(("org_id" = Uuid, Path, description = "Id of the unit.")),
    responses(
        (status = 200, description = "Its sender address.", body = Data<ParcelSenderResponse>, etag),
        (status = 404, description = "There is no such unit; code `shipping.unit_not_found`.", body = Problem),
    )
)]
async fn get_sender(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(org): Path<Uuid>,
) -> Result<Tagged<ParcelSenderResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let view = service.sender_of(&tenant, &principal, org).await?;
    Ok(Tagged { version: view.version(), data: view.into() })
}

/// Set where a unit sends goods from.
///
/// Requires `shipping.manage` at the unit and the `If-Match` header. Carriers collect parcels there and work out their fees from there.
#[endpoint(
    put,
    path = "/senders/{org_id}",
    permission = "shipping.manage",
    params(("org_id" = Uuid, Path, description = "Id of the unit."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = SetParcelSenderRequest,
    responses(
        (status = 200, description = "Its sender address after the change.", body = Data<ParcelSenderResponse>, etag),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_sender(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(org): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetParcelSenderRequest>,
) -> Result<Tagged<ParcelSenderResponse>, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    let expected = if_match.required()?;
    let sender = input.sender.map(Into::into);
    let view = service.set_sender(&tenant, &principal, org, sender, expected).await?;
    Ok(Tagged { version: view.version(), data: view.into() })
}
