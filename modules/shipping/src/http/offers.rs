//! Cách giao, bảng phí, phép thử phí.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use modules_common::scope;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::entity::{Rate, Service, inspection};
use crate::errors::unit_not_found;
use crate::permissions::{SHIPPING_MANAGE, SHIPPING_READ};
use crate::rates::{Ask, Offer, Quoted};
use crate::service::ShippingService;
use crate::services::ServiceInput;
use crate::tariffs::{RateInput, TariffInput, TariffView};
use crate::text::{self, AMOUNT_MAX};

pub(super) fn routes(service: Arc<ShippingService>) -> Routes {
    routes![
        list_services,
        create_service,
        get_service,
        update_service,
        delete_service,
        switch_service,
        list_tariffs,
        create_tariff,
        delete_tariff,
        quote_delivery
    ]
    .with_state(service)
}

/// A way to deliver, offered at its unit and the units below.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DeliveryServiceResponse {
    pub id: Uuid,
    pub org_id: Uuid,
    /// `own` (the shop's courier, or a carrier this server is not connected to), `pickup` (buyers fetch the goods) or `carrier` (a connected carrier).
    pub kind: String,
    #[schema(example = "Giao tiêu chuẩn")]
    pub name: String,
    pub description: Option<String>,
    /// `look`: buyers may see and count the goods before they pay. `try`: they may also try them.
    pub inspection: String,
    pub carrier: Option<String>,
    pub carrier_service: Option<String>,
    /// The carrier is asked for the fee each time; the fee tables are not used.
    pub live_fee: bool,
    pub max_weight_grams: Option<i64>,
    pub max_length_mm: Option<i32>,
    pub max_goods_minor: Option<i64>,
    /// Units below can turn it on or off for themselves.
    pub active: bool,
    pub position: i32,
    /// Units that turned it on or off for themselves, among those you may see. Only when one is read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units: Option<Vec<DeliveryServiceUnitResponse>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Version of the way to deliver: the `ETag` of the REST responses, without quotes.
    pub version: String,
}

/// What a unit says about a way to deliver.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DeliveryServiceUnitResponse {
    pub org_id: Uuid,
    pub active: bool,
}

impl From<Service> for DeliveryServiceResponse {
    fn from(row: Service) -> Self {
        DeliveryServiceResponse {
            version: version_string(row.updated_at),
            id: row.id,
            org_id: row.org_id,
            kind: row.kind,
            name: row.name,
            description: row.description,
            inspection: row.inspection,
            carrier: row.carrier,
            carrier_service: row.carrier_service,
            live_fee: row.live_fee,
            max_weight_grams: row.max_weight_grams,
            max_length_mm: row.max_length_mm,
            max_goods_minor: row.max_goods_minor,
            active: row.active,
            position: row.position,
            units: None,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// Everything about a way to deliver except its unit.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveryServiceRequest {
    /// `own`, `pickup` or `carrier`. It cannot be changed later.
    #[schema(example = "own")]
    kind: String,
    /// Buyers see it; at most 200 characters.
    #[schema(example = "Giao tiêu chuẩn")]
    name: String,
    /// Buyers see it; at most 2000 characters: hours, where to fetch the goods, where you do not deliver, what happens when they are not at home.
    description: Option<String>,
    /// What buyers may do before they pay: `look` (default) or `try`. They can always look: the law forbids to keep a consumer from checking the goods.
    inspection: Option<String>,
    /// For `carrier`: name of a connected carrier (`GET /shipping/carriers`).
    carrier: Option<String>,
    /// For `carrier`: code of its service, at most 100 characters.
    carrier_service: Option<String>,
    /// For `carrier`: ask it for the fee each time instead of using a fee table. Default `false`.
    live_fee: Option<bool>,
    /// Not offered for heavier orders (or, with a fee table that counts volume, bigger ones).
    max_weight_grams: Option<i64>,
    /// Not offered when the longest side of an item is longer.
    max_length_mm: Option<i32>,
    /// Not offered when the goods cost more.
    max_goods_minor: Option<i64>,
    /// Default `true`.
    active: Option<bool>,
    /// 0 to 10000, lowest first. Default 100.
    #[schema(minimum = 0, maximum = 10000)]
    position: Option<i32>,
}

impl From<DeliveryServiceRequest> for ServiceInput {
    fn from(input: DeliveryServiceRequest) -> Self {
        ServiceInput {
            kind: input.kind,
            name: input.name,
            description: input.description,
            inspection: input.inspection.unwrap_or_else(|| inspection::LOOK.to_owned()),
            carrier: input.carrier,
            carrier_service: input.carrier_service,
            live_fee: input.live_fee.unwrap_or(false),
            max_weight_grams: input.max_weight_grams,
            max_length_mm: input.max_length_mm,
            max_goods_minor: input.max_goods_minor,
            active: input.active.unwrap_or(true),
            position: input.position.unwrap_or(100),
        }
    }
}

/// A new way to deliver.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateDeliveryServiceRequest {
    /// Unit of the organization tree; omitted: your only unit. It cannot be changed later.
    pub(crate) org_id: Option<Uuid>,
    #[schema(inline)]
    pub(crate) service: DeliveryServiceRequest,
}

/// The way to deliver as it should be; it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateDeliveryServiceRequest {
    #[schema(inline)]
    pub(crate) service: DeliveryServiceRequest,
}

/// What a unit says about a way to deliver of a unit above it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SwitchDeliveryServiceRequest {
    /// `true` or `false`: on or off at this unit and those below that say nothing. `null` or omitted: like the unit above.
    pub(crate) active: Option<bool>,
}

/// Which ways to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ServiceListQuery {
    /// Only those of exactly this unit of the organization tree.
    org_id: Option<Uuid>,
}

/// A fee table.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DeliveryTariffResponse {
    pub id: Uuid,
    pub service_id: Uuid,
    /// It applies from this moment until the next table of the same way to deliver starts.
    pub starts_at: Timestamp,
    /// It applies now.
    pub in_force: bool,
    #[schema(example = "VND")]
    pub currency: String,
    /// Cubic centimetres that count as one kilogram; `null`: only the weight counts.
    pub volume_divisor: Option<i32>,
    pub note: Option<String>,
    pub created_at: Timestamp,
    pub rates: Vec<DeliveryRateResponse>,
}

/// A line of a fee table.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DeliveryRateResponse {
    /// `null`: wherever no other line names the place.
    pub zone_id: Option<Uuid>,
    pub from_goods_minor: i64,
    pub up_to_grams: Option<i64>,
    pub fee_minor: i64,
    pub base_grams: i64,
    pub step_grams: Option<i64>,
    pub step_fee_minor: i64,
    pub free_from_minor: Option<i64>,
    pub min_days: Option<i32>,
    pub max_days: Option<i32>,
}

impl From<Rate> for DeliveryRateResponse {
    fn from(row: Rate) -> Self {
        DeliveryRateResponse {
            zone_id: row.zone_id,
            from_goods_minor: row.from_goods_minor,
            up_to_grams: row.up_to_grams,
            fee_minor: row.fee_minor,
            base_grams: row.base_grams,
            step_grams: row.step_grams,
            step_fee_minor: row.step_fee_minor,
            free_from_minor: row.free_from_minor,
            min_days: row.min_days,
            max_days: row.max_days,
        }
    }
}

impl From<TariffView> for DeliveryTariffResponse {
    fn from(view: TariffView) -> Self {
        DeliveryTariffResponse {
            id: view.tariff.id,
            service_id: view.tariff.service_id,
            starts_at: view.tariff.starts_at,
            in_force: view.in_force,
            currency: view.tariff.currency,
            volume_divisor: view.tariff.volume_divisor,
            note: view.tariff.note,
            created_at: view.tariff.created_at,
            rates: view.rates.into_iter().map(Into::into).collect(),
        }
    }
}

/// A line of a fee table. For an address, the lines of the zone that names it most precisely count (commune, then province, then lines without a zone);
/// among them the one with the highest `from_goods_minor` reached, then the lowest `up_to_grams` that is enough. No such line: not delivered there.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveryRateRequest {
    /// A zone of the unit of the way to deliver or of a unit above it. Omitted: wherever no other line names the place.
    zone_id: Option<Uuid>,
    /// For goods that cost at least this much after discounts. Default 0.
    from_goods_minor: Option<i64>,
    /// For at most this weight. Omitted: any.
    up_to_grams: Option<i64>,
    /// Tax included, in the smallest unit of the currency of the shop. Covers `base_grams`.
    #[schema(minimum = 0, example = 30000)]
    fee_minor: i64,
    /// Default 0.
    base_grams: Option<i64>,
    /// Each started step above `base_grams` adds `step_fee_minor`. Omitted: weight adds nothing.
    step_grams: Option<i64>,
    step_fee_minor: Option<i64>,
    /// Free when the goods cost at least this much after discounts. Omitted: never.
    free_from_minor: Option<i64>,
    /// Buyers get the goods within `min_days` to `max_days` days from the day they order. Required unless they fetch the goods: the law wants them to
    /// know before they order.
    #[schema(minimum = 0, maximum = 90)]
    min_days: Option<i32>,
    #[schema(minimum = 0, maximum = 90)]
    max_days: Option<i32>,
}

/// A new fee table. A table that started can no longer be changed: add the next one.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateDeliveryTariffRequest {
    /// When it starts to apply, at most two years ahead. Omitted: now.
    starts_at: Option<Timestamp>,
    /// Cubic centimetres that count as one kilogram (carriers use 5000 or 6000); the higher of weight and volume counts. Omitted: only the weight.
    #[schema(minimum = 1000, maximum = 100000)]
    volume_divisor: Option<i32>,
    /// At most 500 characters; only staff sees it.
    note: Option<String>,
    /// 1 to 500 lines.
    #[schema(inline, min_items = 1, max_items = 500)]
    rates: Vec<DeliveryRateRequest>,
}

impl From<CreateDeliveryTariffRequest> for TariffInput {
    fn from(input: CreateDeliveryTariffRequest) -> Self {
        let rate = |rate: DeliveryRateRequest| RateInput {
            zone_id: rate.zone_id,
            from_goods_minor: rate.from_goods_minor.unwrap_or(0),
            up_to_grams: rate.up_to_grams,
            fee_minor: rate.fee_minor,
            base_grams: rate.base_grams.unwrap_or(0),
            step_grams: rate.step_grams,
            step_fee_minor: rate.step_fee_minor.unwrap_or(0),
            free_from_minor: rate.free_from_minor,
            min_days: rate.min_days,
            max_days: rate.max_days,
        };
        TariffInput {
            starts_at: input.starts_at,
            volume_divisor: input.volume_divisor,
            note: input.note,
            rates: input.rates.into_iter().map(rate).collect(),
        }
    }
}

/// Goods to price.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct QuoteDeliveryGoodsRequest {
    variant_id: Uuid,
    #[schema(minimum = 1, example = 1)]
    quantity: i64,
}

/// What to send, and where.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct QuoteDeliveryRequest {
    /// The unit that sells; omitted: your only unit.
    org_id: Option<Uuid>,
    /// Codes of `GET /address/provinces`. Omitted: not known yet.
    province_code: Option<String>,
    commune_code: Option<String>,
    /// 1 to 200 lines.
    #[schema(inline, min_items = 1, max_items = 200)]
    goods: Vec<QuoteDeliveryGoodsRequest>,
    /// What the goods cost after discounts, tax included.
    #[schema(minimum = 0, example = 250000)]
    goods_minor: i64,
}

/// What each way to deliver would cost.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct QuoteDeliveryResponse {
    pub currency: String,
    /// The weight of the goods as the catalog has it.
    pub weight_grams: i64,
    /// Variants without a weight in the catalog: they count as 0 grams, so the fee may be too low.
    pub variants_without_weight: Vec<Uuid>,
    /// Every way to deliver turned on at the unit, in the order buyers see them.
    pub services: Vec<QuotedDeliveryServiceResponse>,
}

/// A way to deliver and its fee, or why buyers are not offered it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct QuotedDeliveryServiceResponse {
    pub service_id: Uuid,
    pub name: String,
    pub kind: String,
    pub fee_minor: Option<i64>,
    pub min_days: Option<i32>,
    pub max_days: Option<i32>,
    /// `address_missing`, `not_served`, `too_heavy`, `too_long`, `goods_too_cheap`, `goods_too_valuable`, `no_fee_table` or `carrier_unavailable`.
    pub not_offered: Option<String>,
}

impl From<Offer> for QuotedDeliveryServiceResponse {
    fn from(offer: Offer) -> Self {
        let priced = offer.result.ok();
        let days = priced.and_then(|priced| priced.days);
        QuotedDeliveryServiceResponse {
            service_id: offer.service.id,
            name: offer.service.name,
            kind: offer.service.kind,
            fee_minor: priced.map(|priced| priced.fee_minor),
            min_days: days.map(|(fewest, _)| fewest),
            max_days: days.map(|(_, most)| most),
            not_offered: offer.result.err().map(|why| why.as_str().to_owned()),
        }
    }
}

/// Phần chung của REST và tool.
pub(crate) async fn quoted(
    service: &ShippingService,
    tenant: &TenantContext,
    principal: &Principal,
    input: QuoteDeliveryRequest,
) -> Result<QuoteDeliveryResponse, Error> {
    let mut problems = Vec::new();
    text::range("goods_minor", input.goods_minor, 0, AMOUNT_MAX, &mut problems);
    if input.goods.is_empty() || input.goods.len() > 200 {
        problems.push(
            FieldError::new("goods", "length", "must have 1 to {max} lines").with_param("max", 200),
        );
    }
    for (at, line) in input.goods.iter().enumerate() {
        let field = format!("goods.{at}.quantity");
        text::range(&field, line.quantity, 1, 1_000_000, &mut problems);
    }
    text::finish(problems)?;
    let read = tenant.db().read_latest();
    let org = match input.org_id {
        Some(org) => org,
        None => principal.default_unit(&read, &SHIPPING_READ).await?.as_uuid(),
    };
    scope::read(principal, &read, &SHIPPING_READ, org, unit_not_found).await?;
    let currency = service.catalog.currency(tenant).await?;
    let goods: Vec<(Uuid, i64)> =
        input.goods.iter().map(|line| (line.variant_id, line.quantity)).collect();
    let ask = Ask {
        org_id: org,
        currency,
        province_code: input.province_code.as_deref(),
        commune_code: input.commune_code.as_deref(),
        goods: &goods,
        goods_minor: input.goods_minor,
    };
    let Quoted { load, without_weight, offers } = service.quote(tenant, ask).await?;
    Ok(QuoteDeliveryResponse {
        currency: currency.code().to_owned(),
        weight_grams: load.grams,
        variants_without_weight: without_weight,
        services: offers.into_iter().map(Into::into).collect(),
    })
}

/// Cách giao kèm các nút tự bật tắt nó.
pub(crate) async fn full(
    service: &ShippingService,
    tenant: &TenantContext,
    principal: &Principal,
    row: Service,
) -> Result<DeliveryServiceResponse, Error> {
    let mut switches = service.switches_of(tenant, principal, &[row.id]).await?;
    let own = switches.remove(&row.id).unwrap_or_default();
    let units = own
        .into_iter()
        .map(|one| DeliveryServiceUnitResponse { org_id: one.org_id, active: one.active });
    Ok(DeliveryServiceResponse { units: Some(units.collect()), ..row.into() })
}

/// List ways to deliver.
///
/// Requires `shipping.read`; its scope decides which units count. In the order buyers see them. As long as a shop has none here, the fixed fees of
/// `/orders/shipping-methods` stay in use; from the first one on, only these count.
#[endpoint(
    get,
    path = "/services",
    permission = "shipping.read",
    params(ServiceListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of ways to deliver.", body = Page<DeliveryServiceResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_services(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ServiceListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<DeliveryServiceResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let page = PageRequest::try_from(page)?;
    let page = service.list_services(&tenant, &principal, query.org_id, &page).await?;
    Ok(page.map(Into::into))
}

/// Add a way to deliver.
///
/// Requires `shipping.manage` at its unit. Buyers are offered it once it has a fee table (`POST /shipping/services/{id}/tariffs`) or asks its carrier
/// for the fee. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/services",
    permission = "shipping.manage",
    request_body = CreateDeliveryServiceRequest,
    responses(
        (status = 201, description = "Created.", body = Data<DeliveryServiceResponse>),
        (status = 409, description = "The unit has too many; code `shipping.too_many_services`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_service(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateDeliveryServiceRequest>,
) -> Result<Created<DeliveryServiceResponse>, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    let (org, input) = (input.org_id, input.service.into());
    let row = service.create_service(&tenant, &principal, org, input).await?;
    Ok(Created::new(format!("/shipping/services/{}", row.id), row.into()))
}

/// Get a way to deliver.
///
/// Requires `shipping.read` at its unit.
#[endpoint(
    get,
    path = "/services/{id}",
    permission = "shipping.read",
    params(("id" = Uuid, Path, description = "Id of the way to deliver.")),
    responses(
        (status = 200, description = "The way to deliver.", body = Data<DeliveryServiceResponse>),
        (status = 404, description = "Nothing with this id; code `shipping.service_not_found`.", body = Problem),
    )
)]
async fn get_service(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<DeliveryServiceResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let row = service.get_service(&tenant, &principal, id).await?;
    Ok(Data { data: full(&service, &tenant, &principal, row).await? })
}

/// Change a way to deliver.
///
/// Requires `shipping.manage` at its unit and the `If-Match` header. Orders and parcels keep the name and fee they had.
#[endpoint(
    put,
    path = "/services/{id}",
    permission = "shipping.manage",
    params(("id" = Uuid, Path, description = "Id of the way to deliver."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateDeliveryServiceRequest,
    responses(
        (status = 200, description = "The way to deliver after the change.", body = Data<DeliveryServiceResponse>, etag),
        (status = 404, description = "Nothing with this id; code `shipping.service_not_found`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_service(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateDeliveryServiceRequest>,
) -> Result<Tagged<DeliveryServiceResponse>, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    let expected = if_match.required()?;
    let input = input.service.into();
    let row = service.update_service(&tenant, &principal, id, input, expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Delete a way to deliver, with its fee tables.
///
/// Requires `shipping.manage` at its unit and the `If-Match` header. To stop offering it and keep its fee tables as a record, turn it off instead.
/// Orders and parcels keep a copy of what they need.
#[endpoint(
    delete,
    path = "/services/{id}",
    permission = "shipping.manage",
    params(("id" = Uuid, Path, description = "Id of the way to deliver."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "Nothing with this id; code `shipping.service_not_found`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_service(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    let expected = if_match.required()?;
    service.delete_service(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// Turn a way to deliver on or off for a unit.
///
/// Requires `shipping.manage` at that unit, not at the unit of the way to deliver: each shop decides for itself. The nearest unit above that says
/// something counts for a unit that says nothing. At the unit of the way to deliver itself this changes its `active`.
#[endpoint(
    put,
    path = "/services/{id}/units/{org_id}",
    permission = "shipping.manage",
    params(("id" = Uuid, Path, description = "Id of the way to deliver."), ("org_id" = Uuid, Path, description = "Id of the unit.")),
    request_body = SwitchDeliveryServiceRequest,
    responses(
        (status = 204, description = "Done."),
        (status = 404, description = "No such way to deliver at this unit or above it; code `shipping.service_not_found`.", body = Problem),
        (status = 422, description = "At the unit of the way to deliver itself `active` is required; see `errors`.", body = Problem),
    )
)]
async fn switch_service(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, org)): Path<(Uuid, Uuid)>,
    ValidJson(input): ValidJson<SwitchDeliveryServiceRequest>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    service.switch_service(&tenant, &principal, id, org, input.active).await?;
    Ok(NoContent)
}

/// List the fee tables of a way to deliver.
///
/// Requires `shipping.read` at its unit. The one made last first; `in_force` marks the one that applies now.
#[endpoint(
    get,
    path = "/services/{id}/tariffs",
    permission = "shipping.read",
    params(("id" = Uuid, Path, description = "Id of the way to deliver."), PageQuery),
    responses(
        (status = 200, description = "One page of fee tables.", body = Page<DeliveryTariffResponse>),
        (status = 404, description = "Nothing with this id; code `shipping.service_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_tariffs(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<DeliveryTariffResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    let page = PageRequest::try_from(page)?;
    Ok(service.list_tariffs(&tenant, &principal, id, &page).await?.map(Into::into))
}

/// Add a fee table.
///
/// Requires `shipping.manage` at the unit of the way to deliver. It replaces the one before from `starts_at` on; that one stays as a record. Orders
/// already placed keep their fee.
#[endpoint(
    post,
    path = "/services/{id}/tariffs",
    permission = "shipping.manage",
    params(("id" = Uuid, Path, description = "Id of the way to deliver.")),
    request_body = CreateDeliveryTariffRequest,
    responses(
        (status = 201, description = "Created.", body = Data<DeliveryTariffResponse>),
        (status = 404, description = "Nothing with this id; code `shipping.service_not_found`.", body = Problem),
        (status = 409, description = "Another table starts at the same moment (`shipping.tariff_exists`), or there are too many (`shipping.too_many_tariffs`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_tariff(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CreateDeliveryTariffRequest>,
) -> Result<Created<DeliveryTariffResponse>, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    let view = service.create_tariff(&tenant, &principal, id, input.into()).await?;
    Ok(Created::new(format!("/shipping/services/{id}/tariffs"), view.into()))
}

/// Delete a fee table that has not started.
///
/// Requires `shipping.manage` at the unit of the way to deliver.
#[endpoint(
    delete,
    path = "/services/{id}/tariffs/{tariff_id}",
    permission = "shipping.manage",
    params(("id" = Uuid, Path, description = "Id of the way to deliver."), ("tariff_id" = Uuid, Path, description = "Id of the fee table.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No such way to deliver (`shipping.service_not_found`) or fee table (`shipping.tariff_not_found`).", body = Problem),
        (status = 409, description = "It already started; code `shipping.tariff_started`.", body = Problem),
    )
)]
async fn delete_tariff(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, tariff)): Path<(Uuid, Uuid)>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    service.delete_tariff(&tenant, &principal, id, tariff).await?;
    Ok(NoContent)
}

/// Try what delivery would cost.
///
/// Requires `shipping.read` at the unit. For checking fee tables: the same answer buyers get at checkout, and why a way to deliver is not offered.
#[endpoint(
    post,
    path = "/quote",
    permission = "shipping.read",
    request_body = QuoteDeliveryRequest,
    responses(
        (status = 200, description = "Every way to deliver turned on there.", body = Data<QuoteDeliveryResponse>),
        (status = 404, description = "There is no such unit; code `shipping.unit_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn quote_delivery(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<QuoteDeliveryRequest>,
) -> Result<Data<QuoteDeliveryResponse>, Error> {
    principal.may_attempt(&SHIPPING_READ)?;
    Ok(Data { data: quoted(&service, &tenant, &principal, input).await? })
}
