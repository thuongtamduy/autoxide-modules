//! Endpoint REST của giá nâng cao, dưới `/api/v1/catalog`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, Path, Query, Routes, State, ValidJson, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use uuid::Uuid;

use super::changes::{NewPrices, PriceService};
use super::dto::{
    CreatePriceListRequest, PriceChangeResponse, PriceChangesRequest, PriceChangesResponse,
    PriceHistoryQuery, PriceHistoryResponse, PriceListResponse, PricePlanQuery, PricePlanResponse,
    StopPricePlansRequest, StoppedPricePlansResponse, UnitPriceQuery, UnitPricesResponse,
    UpdatePriceListRequest,
};
use super::entity::PriceList;
use super::lists::{PriceFilter, PriceListChanges};
use crate::permissions::{CATALOG_PRICES_WRITE, CATALOG_READ};

pub(super) fn routes(service: Arc<PriceService>) -> Routes {
    routes![
        change_prices,
        list_price_plans,
        stop_price_plans,
        list_price_history,
        get_unit_prices,
        list_price_lists,
        create_price_list,
        update_price_list,
        delete_price_list,
    ]
    .with_state(service)
}

/// Set prices: now or later, for good or for a time, for every buyer or a price list, one variant or many.
///
/// Requires `catalog.prices.write` at the unit where the prices apply. All items are set or none.
///
/// What a buyer pays at a unit: the price of the nearest unit; in the same unit a temporary price before a lasting one, then
/// the one that started last. The price of a buyer's price list applies when it is lower than that, both with tax. The list price of the
/// product is its lasting price for everyone at its own unit: without `org_id`, `price_list_id`, `starts_at` and `ends_at`
/// this request sets it at once, and with only `starts_at` it becomes the list price then. Two temporary prices of the same
/// place cannot overlap. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/price-changes",
    permission = "catalog.prices.write",
    request_body = PriceChangesRequest,
    responses(
        (status = 200, description = "The prices set.", body = Data<PriceChangesResponse>),
        (status = 409, description = "A price is not the one you expected (`catalog.price_moved`), another price is planned for the same time and place (`catalog.price_plan_overlap`), or too many are (`catalog.price_plans_full`); see `errors`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn change_prices(
    State(service): State<Arc<PriceService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<PriceChangesRequest>,
) -> Result<Data<PriceChangesResponse>, Error> {
    principal.may_attempt(&CATALOG_PRICES_WRITE)?;
    let changed = service.change(&tenant, &principal, NewPrices::from(input)).await?;
    let changes = changed.into_iter().map(PriceChangeResponse::from).collect();
    Ok(Data { data: PriceChangesResponse { changes } })
}

/// List price plans: the prices set for a time, a store or a price list.
///
/// Requires `catalog.read`. Newest first unless `order=asc`. List prices are on the product.
#[endpoint(
    get,
    path = "/price-plans",
    permission = "catalog.read",
    params(PricePlanQuery, PageQuery),
    responses(
        (status = 200, description = "One page of price plans.", body = Page<PricePlanResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_price_plans(
    State(service): State<Arc<PriceService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<PricePlanQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<PricePlanResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.plans(&tenant, &principal, PriceFilter::from(filter), &request).await?;
    Ok(page.map(PricePlanResponse::from))
}

/// Stop price plans now.
///
/// Requires `catalog.prices.write` at the unit of each price. One that has not started is cancelled; one that applies ends, and
/// buyers pay the next price at once. To change a plan, stop it and set another.
#[endpoint(
    post,
    path = "/price-plans/stop",
    permission = "catalog.prices.write",
    request_body = StopPricePlansRequest,
    responses(
        (status = 200, description = "The price plans, stopped.", body = Data<StoppedPricePlansResponse>),
        (status = 404, description = "No price plan with one of the ids; code `catalog.price_plan_not_found`.", body = Problem),
        (status = 409, description = "One has ended, was cancelled or has become the list price; code `catalog.price_plan_over`. Nothing was changed.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn stop_price_plans(
    State(service): State<Arc<PriceService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<StopPricePlansRequest>,
) -> Result<Data<StoppedPricePlansResponse>, Error> {
    principal.may_attempt(&CATALOG_PRICES_WRITE)?;
    let stopped = service.stop(&tenant, &principal, &input.ids).await?;
    let plans = stopped.into_iter().map(PricePlanResponse::from).collect();
    Ok(Data { data: StoppedPricePlansResponse { plans } })
}

/// List the price history.
///
/// Requires `catalog.read`. The last line written first unless `order=asc`. Every price that applied is there, also of
/// variants deleted since; lines are never changed or deleted.
#[endpoint(
    get,
    path = "/price-history",
    permission = "catalog.read",
    params(PriceHistoryQuery, PageQuery),
    responses(
        (status = 200, description = "One page of the price history.", body = Page<PriceHistoryResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_price_history(
    State(service): State<Arc<PriceService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<PriceHistoryQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<PriceHistoryResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.history(&tenant, &principal, PriceFilter::from(filter), &request).await?;
    Ok(page.map(PriceHistoryResponse::from))
}

/// Get what a buyer pays for a product at a unit now.
///
/// Requires `catalog.read` at that unit. The website of the unit shows the same prices. A variant without a price there is
/// left out. It does not say whether the product is on sale.
#[endpoint(
    get,
    path = "/unit-prices",
    permission = "catalog.read",
    params(UnitPriceQuery),
    responses(
        (status = 200, description = "The prices.", body = Data<UnitPricesResponse>),
        (status = 404, description = "The unit sells no product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 422, description = "A parameter is missing or invalid; see `errors`.", body = Problem),
    )
)]
async fn get_unit_prices(
    State(service): State<Arc<PriceService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<UnitPriceQuery>,
) -> Result<Data<UnitPricesResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let (product, org, list) = (query.product_id, query.org_id, query.price_list_id);
    let currency = query.currency.as_deref();
    let found = service.unit_prices(&tenant, &principal, product, org, list, currency).await?;
    Ok(Data { data: UnitPricesResponse::of(found) })
}

fn tagged(list: PriceList) -> Tagged<PriceListResponse> {
    Tagged { version: list.updated_at, data: list.into() }
}

/// List price lists.
///
/// Requires `catalog.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/price-lists",
    permission = "catalog.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of price lists.", body = Page<PriceListResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_price_lists(
    State(service): State<Arc<PriceService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<PriceListResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.lists(&tenant, &principal, &request).await?.map(PriceListResponse::from))
}

/// Create a price list.
///
/// Requires `catalog.prices.write`. Give it prices with `POST /price-changes`. Who may use it is decided elsewhere (customer
/// groups). Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/price-lists",
    permission = "catalog.prices.write",
    request_body = CreatePriceListRequest,
    responses(
        (status = 201, description = "Created.", body = Data<PriceListResponse>),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_price_list(
    State(service): State<Arc<PriceService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreatePriceListRequest>,
) -> Result<Created<PriceListResponse>, Error> {
    principal.may_attempt(&CATALOG_PRICES_WRITE)?;
    let list = service.create_list(&tenant, &principal, input.org_id, &input.name).await?;
    Ok(Created::new(format!("/catalog/price-lists/{}", list.id), list.into()))
}

/// Change a price list: its name, or turn it on or off.
///
/// Requires `catalog.prices.write` and the `If-Match` header.
#[endpoint(
    patch,
    path = "/price-lists/{id}",
    permission = "catalog.prices.write",
    params(("id" = Uuid, Path, description = "Id of the price list."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdatePriceListRequest,
    responses(
        (status = 200, description = "The price list after the change.", body = Data<PriceListResponse>, etag),
        (status = 404, description = "No price list with this id; code `catalog.price_list_not_found`.", body = Problem),
        (status = 412, description = "The price list changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_price_list(
    State(service): State<Arc<PriceService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdatePriceListRequest>,
) -> Result<Tagged<PriceListResponse>, Error> {
    principal.may_attempt(&CATALOG_PRICES_WRITE)?;
    let expected = if_match.required()?;
    let changes = PriceListChanges { name: input.name, active: input.active };
    Ok(tagged(service.update_list(&tenant, &principal, id, changes, expected).await?))
}

/// Delete a price list that never had a price.
///
/// Requires `catalog.prices.write` and the `If-Match` header. One that has had prices can only be turned off (`active`).
///
/// An AI agent's call waits for a person to approve it.
#[endpoint(
    delete,
    path = "/price-lists/{id}",
    permission = "catalog.prices.write",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the price list."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No price list with this id; code `catalog.price_list_not_found`.", body = Problem),
        (status = 409, description = "It has had prices; code `catalog.price_list_in_use`.", body = Problem),
        (status = 412, description = "The price list changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_price_list(
    State(service): State<Arc<PriceService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CATALOG_PRICES_WRITE)?;
    service.delete_list(&tenant, &principal, id, if_match.required()?).await?;
    Ok(NoContent)
}
