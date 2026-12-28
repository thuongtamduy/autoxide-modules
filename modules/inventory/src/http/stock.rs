//! Endpoint đọc tồn, lô, sổ kho, số bán được, và đặt ngưỡng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version::{IfMatch, Tagged};
use modules_common::scope;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{GoodsCost, UnitCost, choice, version};
use crate::api::{Availability, StockQuery};
use crate::availability::too_many;
use crate::entity::{Lot, kind, level};
use crate::goods::GoodsName;
use crate::permissions::{INVENTORY_MANAGE, INVENTORY_READ};
use crate::sellable::available;
use crate::service::InventoryService;
use crate::stock::{EntryFilter, EntryView, LotFilter, StockFilter, StockSettings, StockView};

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![
        list_stock,
        get_stock,
        set_stock_settings,
        list_reorder,
        get_availability,
        list_lots,
        list_ledger,
    ]
    .with_state(service)
}

/// The stock of a variant in a warehouse. Quantities are whole numbers of the unit the variant is sold in.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct StockResponse {
    id: Uuid,
    /// Unit of the warehouse.
    org_id: Uuid,
    warehouse_id: Uuid,
    variant_id: Uuid,
    /// What the catalog calls it; `null` when it is no longer there.
    goods: Option<GoodsName>,
    /// Goods in the warehouse, expired lots included.
    on_hand: i64,
    /// Held for orders.
    reserved: i64,
    /// In lots that have expired: not sold.
    expired: i64,
    /// In lots with fewer days left than `min_days_left`, and not held: not sold either.
    short_dated: i64,
    /// `on_hand - expired - short_dated - reserved`: what may still be sold. Below zero when more was promised than is there.
    available: i64,
    /// On its way from another warehouse.
    incoming: i64,
    /// Ordered from suppliers for this warehouse, not here yet.
    ordered: i64,
    /// How many of the goods here have a serial number recorded.
    serials: i64,
    /// What the goods here cost. Only for those with `inventory.costs.read`; `null` also when no cost is known, or when lots are counted in different
    /// currencies (see the lots, or the export `inventory.stock`).
    cost: Option<GoodsCost>,
    /// `in_stock`, `low_stock` or `out_of_stock`.
    level: String,
    /// At or below this many `available` it is `low_stock`; `null`: never.
    low_threshold: Option<i64>,
    /// Whether it may be sold before it arrives; `null`: as the warehouse says.
    allow_backorder: Option<bool>,
    /// How many there should be after ordering more; `null`: just enough not to be low.
    reorder_to: Option<i64>,
    /// Only goods with at least this many days left are sold; `null`: until their last day.
    min_days_left: Option<i32>,
    /// Where it lies in the warehouse.
    location: Option<String>,
    updated_at: Timestamp,
    /// Version of the settings, `low_threshold` to `location`; it does not change when goods move.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<StockView> for StockResponse {
    fn from(view: StockView) -> Self {
        let StockView { stock, unsellable, incoming, ordered, serials, worth, goods } = view;
        StockResponse {
            available: available(&stock, unsellable.total()),
            version: version(stock.settings_at),
            id: stock.id,
            org_id: stock.org_id,
            warehouse_id: stock.warehouse_id,
            variant_id: stock.variant_id,
            goods,
            on_hand: stock.on_hand,
            reserved: stock.reserved,
            expired: unsellable.expired,
            short_dated: unsellable.short_dated,
            incoming,
            ordered,
            serials,
            cost: worth
                .and_then(|worth| GoodsCost::of(worth.costed(), worth.minor(), worth.code())),
            level: stock.level,
            low_threshold: stock.low_threshold,
            allow_backorder: stock.allow_backorder,
            reorder_to: stock.reorder_to,
            min_days_left: stock.min_days_left,
            location: stock.location,
            updated_at: stock.updated_at,
        }
    }
}

/// A lot in a warehouse.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LotResponse {
    id: Uuid,
    org_id: Uuid,
    warehouse_id: Uuid,
    variant_id: Uuid,
    goods: Option<GoodsName>,
    #[schema(example = "L2026-041")]
    code: String,
    manufactured_on: Option<Date>,
    /// Last day it may be used.
    expires_on: Option<Date>,
    /// Last day it may be held for a new order: `expires_on` minus the `min_days_left` of the stock.
    sell_until: Option<Date>,
    on_hand: i64,
    reserved: i64,
    /// How many of the goods here have a serial number recorded.
    serials: i64,
    /// What the goods here cost. Only for those with `inventory.costs.read`.
    cost: Option<GoodsCost>,
    created_at: Timestamp,
}

impl From<(Lot, Option<GoodsName>)> for LotResponse {
    fn from((lot, goods): (Lot, Option<GoodsName>)) -> Self {
        LotResponse {
            id: lot.id,
            org_id: lot.org_id,
            warehouse_id: lot.warehouse_id,
            variant_id: lot.variant_id,
            goods,
            code: lot.code,
            manufactured_on: lot.manufactured_on,
            expires_on: lot.expires_on,
            sell_until: lot.sell_until,
            on_hand: lot.on_hand,
            reserved: lot.reserved,
            serials: lot.serials,
            cost: GoodsCost::of(lot.costed, lot.cost_minor, lot.cost_currency),
            created_at: lot.created_at,
        }
    }
}

/// A line of the stock ledger. Lines are never changed or deleted: a mistake is corrected by another line.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LedgerEntryResponse {
    id: Uuid,
    org_id: Uuid,
    warehouse_id: Uuid,
    variant_id: Uuid,
    goods: Option<GoodsName>,
    /// Number of the lot; `null`: not tracked by lot.
    lot: Option<String>,
    /// 1, 2, 3… for each variant in each warehouse, without gaps.
    sequence: i64,
    /// `receipt`, `issue`, `adjustment`, `count`, `transfer_out`, `transfer_in`, `hold`, `release`, `sale`, `return` or `cost` (what the
    /// goods cost was set; two lines: the old cost goes, the new one comes).
    kind: String,
    /// Change of the goods in the warehouse.
    on_hand_change: i64,
    /// Change of the goods held for orders.
    reserved_change: i64,
    /// Goods of the variant in the warehouse after this line.
    on_hand_after: i64,
    reserved_after: i64,
    /// Code of the reason, such as `purchase`, `damage`, `order`.
    reason: String,
    /// Number of a document elsewhere, or the key of the order that holds the goods.
    reference: Option<String>,
    /// Id of what wrote the line: the movement, hold, transfer or stock count.
    source_id: Uuid,
    /// What one unit cost, on receipts that say so. Only for those with `inventory.costs.read`.
    unit_cost: Option<UnitCost>,
    /// Change of what the goods in stock cost: negative when goods leave with their cost. Only for those with `inventory.costs.read`.
    cost_change: Option<GoodsCost>,
    /// The account that did it; `null`: the system, or an account that was deleted.
    created_by: Option<Uuid>,
    /// `user`, `agent`, `service`, `app` or `system`.
    created_by_kind: String,
    created_at: Timestamp,
}

impl From<EntryView> for LedgerEntryResponse {
    fn from(view: EntryView) -> Self {
        let EntryView { entry, lot_code, goods } = view;
        LedgerEntryResponse {
            id: entry.id,
            org_id: entry.org_id,
            warehouse_id: entry.warehouse_id,
            variant_id: entry.variant_id,
            goods,
            lot: lot_code,
            sequence: entry.sequence,
            kind: entry.kind,
            on_hand_change: entry.on_hand_delta,
            reserved_change: entry.reserved_delta,
            on_hand_after: entry.on_hand_after,
            reserved_after: entry.reserved_after,
            reason: entry.reason,
            reference: entry.reference,
            source_id: entry.source_id,
            unit_cost: UnitCost::of(entry.unit_cost_minor, entry.unit_cost_currency),
            cost_change: GoodsCost::of(
                entry.costed_delta,
                entry.cost_delta_minor,
                entry.cost_currency,
            ),
            created_by: entry.created_by,
            created_by_kind: entry.created_by_kind,
            created_at: entry.created_at,
        }
    }
}

/// What a unit can sell of a variant now.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AvailabilityResponse {
    variant_id: Uuid,
    /// `false`: a service or digital goods, which need no stock and can always be sold.
    tracked: bool,
    /// How many can be sold, all warehouses that serve the unit together. For a bundle: how many whole ones.
    available: i64,
    /// It may be sold beyond `available`, before it arrives.
    backorder: bool,
    /// `in_stock`, `low_stock` or `out_of_stock`.
    level: String,
}

impl From<Availability> for AvailabilityResponse {
    fn from(one: Availability) -> Self {
        AvailabilityResponse {
            variant_id: one.variant_id,
            tracked: one.tracked,
            available: one.available,
            backorder: one.backorder,
            level: one.level.as_str().to_owned(),
        }
    }
}

/// The settings of a variant in a warehouse: they replace everything that is set.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StockSettingsRequest {
    /// At or below this many left to sell, the variant is low and the shop is told; `null`: never.
    #[schema(minimum = 0)]
    pub(crate) low_threshold: Option<i64>,
    /// `null`: as the warehouse says.
    pub(crate) allow_backorder: Option<bool>,
    /// How many there should be after ordering more; more than `low_threshold`. `null`: just enough not to be low.
    #[schema(minimum = 1)]
    pub(crate) reorder_to: Option<i64>,
    /// Sell only goods with at least this many days left before they expire; `null`: until their last day.
    #[schema(minimum = 0, maximum = 3650)]
    pub(crate) min_days_left: Option<i32>,
    /// Where it lies in the warehouse, at most 64 characters. Name places from the outside in: a stock count of `A-03` takes in `A-03-2`.
    #[schema(example = "A-03-2")]
    pub(crate) location: Option<String>,
}

impl From<StockSettingsRequest> for StockSettings {
    fn from(input: StockSettingsRequest) -> Self {
        let StockSettingsRequest {
            low_threshold,
            allow_backorder,
            reorder_to,
            min_days_left,
            location,
        } = input;
        StockSettings { low_threshold, allow_backorder, reorder_to, min_days_left, location }
    }
}

/// What to order of a variant for a warehouse.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ReorderResponse {
    stock: StockResponse,
    /// What there will be to sell when everything that is on its way has arrived.
    expected: i64,
    /// How many to order: up to `reorder_to`, or just enough not to be low. 0: enough is on its way.
    suggested: i64,
}

impl From<StockView> for ReorderResponse {
    fn from(view: StockView) -> Self {
        let left = available(&view.stock, view.unsellable.total());
        let expected = left + view.incoming + view.ordered;
        let low = view.stock.low_threshold.unwrap_or(0);
        let target = view.stock.reorder_to.unwrap_or(low + 1);
        let suggested = if expected > low { 0 } else { target - expected };
        ReorderResponse { stock: view.into(), expected, suggested }
    }
}

/// Which goods to order.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ReorderQuery {
    warehouse_id: Option<Uuid>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
}

/// Which stock to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct StockListQuery {
    warehouse_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    /// `in_stock`, `low_stock` or `out_of_stock`.
    level: Option<String>,
    /// Only what lies at a place that starts with this, such as `A-03`.
    location: Option<String>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
}

impl StockListQuery {
    fn filter(self) -> Result<StockFilter, Error> {
        let StockListQuery { warehouse_id, variant_id, level, location, org_id } = self;
        stock_filter(StockFilter { org_id, warehouse_id, variant_id, level, location })
    }
}

pub(crate) fn stock_filter(filter: StockFilter) -> Result<StockFilter, Error> {
    let level = choice("level", filter.level, &level::ALL)?;
    Ok(StockFilter { level, ..filter })
}

/// Which lots to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct LotListQuery {
    warehouse_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    /// Only lots whose last day of sale is before this day. Today gives those that have expired.
    expires_before: Option<Date>,
    /// `true`: only lots with goods left.
    in_stock: Option<bool>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
}

/// Which lines of the ledger to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct LedgerListQuery {
    warehouse_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    /// `receipt`, `issue`, `adjustment`, `count`, `transfer_out`, `transfer_in`, `hold`, `release`, `sale`, `return` or `cost`.
    kind: Option<String>,
    /// Exactly this reference, such as the key of an order.
    reference: Option<String>,
    /// Id of a movement, hold, transfer or stock count: the lines it wrote.
    source_id: Option<Uuid>,
    /// Only lines written at this moment or later.
    from: Option<Timestamp>,
    /// Only lines written before this moment.
    to: Option<Timestamp>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
}

impl LedgerListQuery {
    fn filter(self) -> Result<EntryFilter, Error> {
        entry_filter(EntryFilter {
            org_id: self.org_id,
            warehouse_id: self.warehouse_id,
            variant_id: self.variant_id,
            kind: self.kind,
            reference: self.reference,
            source_id: self.source_id,
            from: self.from,
            to: self.to,
        })
    }
}

pub(crate) fn entry_filter(filter: EntryFilter) -> Result<EntryFilter, Error> {
    let kind = choice("kind", filter.kind, &kind::ALL)?;
    Ok(EntryFilter { kind, ..filter })
}

/// Whose stock to ask for.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct AvailabilityQuery {
    /// Ids of variants, separated by commas, at most 500.
    #[param(example = "01981f6e-7a00-7000-8000-000000000001")]
    variant_ids: String,
    /// The unit that sells; omitted: the whole tenant.
    org_id: Option<Uuid>,
    /// Only from this warehouse.
    warehouse_id: Option<Uuid>,
}

/// Các ID cách nhau bằng dấu phẩy.
pub(crate) fn ids(raw: &str) -> Result<Vec<Uuid>, Error> {
    let parts = raw.split(',').map(str::trim).filter(|part| !part.is_empty());
    let ids: Vec<Option<Uuid>> =
        parts.take(crate::api::MAX_IDS + 1).map(|part| Uuid::parse_str(part).ok()).collect();
    if ids.len() > crate::api::MAX_IDS {
        return Err(too_many());
    }
    let ids: Option<Vec<Uuid>> = ids.into_iter().collect();
    ids.filter(|ids| !ids.is_empty()).ok_or_else(|| {
        Error::validation(vec![FieldError::new(
            "variant_ids",
            "invalid",
            "must be ids of variants separated by commas",
        )])
    })
}

pub(crate) async fn availability(
    service: &InventoryService,
    tenant: &TenantContext,
    principal: &Principal,
    variant_ids: &[Uuid],
    org_id: Option<Uuid>,
    warehouse_id: Option<Uuid>,
) -> Result<Vec<AvailabilityResponse>, Error> {
    let org_id = org_id.unwrap_or_else(|| scope::root(tenant));
    principal.require_at(&tenant.db().read(), &INVENTORY_READ, scope::target(org_id)).await?;
    // Hàng mà nút này không thấy được thì vắng mặt, y như ID không có thật.
    let goods = service.goods(tenant, variant_ids.iter().copied()).await?;
    let hidden = goods.hidden_at(service.catalog.as_ref(), tenant, principal, org_id).await?;
    let seen = variant_ids.iter().copied().filter(|id| !hidden.contains(id));
    let seen: Vec<Uuid> = seen.collect();
    let mut query = StockQuery::new(OrgId::from_uuid(org_id), &seen);
    query.warehouse_id = warehouse_id;
    let found = service.available_at(tenant, query).await?;
    Ok(found.into_iter().map(Into::into).collect())
}

/// List stock.
///
/// Requires `inventory.read`. One line for each variant in each warehouse. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/stock",
    permission = "inventory.read",
    params(StockListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of stock.", body = Page<StockResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_stock(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<StockListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<StockResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list_stock(&tenant, &principal, &filter.filter()?, &request).await?;
    Ok(page.map(Into::into))
}

/// Get the stock of a variant in a warehouse.
///
/// Requires `inventory.read` at the unit of the warehouse. The `ETag` is the version of its settings.
#[endpoint(
    get,
    path = "/warehouses/{id}/stock/{variant_id}",
    permission = "inventory.read",
    params(("id" = Uuid, Path, description = "Id of the warehouse."), ("variant_id" = Uuid, Path, description = "Id of the variant.")),
    responses(
        (status = 200, description = "The stock.", body = Data<StockResponse>),
        (status = 404, description = "No warehouse with this id (`inventory.warehouse_not_found`), or it never had the variant (`inventory.stock_not_found`).", body = Problem),
    )
)]
async fn get_stock(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id)): Path<(Uuid, Uuid)>,
) -> Result<Data<StockResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let view = service.get_stock(&tenant, &principal, id, variant_id).await?;
    Ok(Data { data: view.into() })
}

/// Set how a variant is kept in a warehouse.
///
/// When it is low, how many to order then, whether it may be sold before it arrives, how many days it must still keep, and where it lies. What you
/// send replaces everything that was set. Requires `inventory.manage` at the unit of the warehouse and the `If-Match` header with the `version` of the stock (`*` when the warehouse
/// never had the variant).
#[endpoint(
    put,
    path = "/warehouses/{id}/stock/{variant_id}/settings",
    permission = "inventory.manage",
    params(("id" = Uuid, Path, description = "Id of the warehouse."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed the settings since: `412`.")),
    request_body = StockSettingsRequest,
    responses(
        (status = 200, description = "The stock with its new settings.", body = Data<StockResponse>, etag),
        (status = 404, description = "No warehouse (`inventory.warehouse_not_found`) or variant (`inventory.variant_not_found`) with this id.", body = Problem),
        (status = 409, description = "The variant has no stock of its own, such as a service or a bundle; code `inventory.not_stocked`.", body = Problem),
        (status = 412, description = "The settings changed since you read them; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_stock_settings(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<StockSettingsRequest>,
) -> Result<Tagged<StockResponse>, Error> {
    principal.may_attempt(&INVENTORY_MANAGE)?;
    let expected = if_match.required()?;
    let slot = (id, variant_id);
    let view =
        service.set_stock_settings(&tenant, &principal, slot, input.into(), expected).await?;
    Ok(Tagged { version: view.stock.settings_at, data: view.into() })
}

/// List what to order.
///
/// Requires `inventory.read`. The variants with a `low_threshold` that are low or out now, with how many to order once what is on its way is
/// counted. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/reorder",
    permission = "inventory.read",
    params(ReorderQuery, PageQuery),
    responses(
        (status = 200, description = "One page of variants that are low.", body = Page<ReorderResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_reorder(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<ReorderQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ReorderResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let ReorderQuery { warehouse_id, org_id } = filter;
    let page = service.list_reorder(&tenant, &principal, org_id, warehouse_id, &request).await?;
    Ok(page.map(Into::into))
}

/// Get what a unit can sell.
///
/// Requires `inventory.read` at that unit. Counts its own warehouses, those above it that serve the units below, and those that serve everyone.
/// Unknown variants are left out.
#[endpoint(
    get,
    path = "/availability",
    permission = "inventory.read",
    params(AvailabilityQuery),
    responses(
        (status = 200, description = "One entry for each variant, by id.", body = Data<Vec<AvailabilityResponse>>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn get_availability(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<AvailabilityQuery>,
) -> Result<Data<Vec<AvailabilityResponse>>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let ids = ids(&query.variant_ids)?;
    let (org, house) = (query.org_id, query.warehouse_id);
    Ok(Data { data: availability(&service, &tenant, &principal, &ids, org, house).await? })
}

/// List lots.
///
/// Requires `inventory.read`. Only goods tracked by lot. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/lots",
    permission = "inventory.read",
    params(LotListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of lots.", body = Page<LotResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_lots(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<LotListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<LotResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let filter = LotFilter {
        org_id: filter.org_id,
        warehouse_id: filter.warehouse_id,
        variant_id: filter.variant_id,
        expires_before: filter.expires_before,
        in_stock: filter.in_stock.unwrap_or(false),
    };
    let page = service.list_lots(&tenant, &principal, &filter, &request).await?;
    Ok(page.map(Into::into))
}

/// List the stock ledger.
///
/// Requires `inventory.read`. Every change of every stock, who made it and why. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/ledger",
    permission = "inventory.read",
    params(LedgerListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of the ledger.", body = Page<LedgerEntryResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_ledger(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<LedgerListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<LedgerEntryResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list_entries(&tenant, &principal, &filter.filter()?, &request).await?;
    Ok(page.map(Into::into))
}
