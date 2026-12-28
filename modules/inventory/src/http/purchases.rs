//! Endpoint đơn mua hàng và nhận hàng về.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version::{IfMatch, Tagged};
use modules_money::Ratio;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{LotRequest, choice, exact, version};
use crate::entity::{Purchase, purchase_status};
use crate::goods::{Goods, GoodsName};
use crate::landed::ArrivedCost;
use crate::permissions::{INVENTORY_PURCHASE, INVENTORY_READ, INVENTORY_WRITE};
use crate::purchases::{
    Arrival, ArrivedLine, PurchaseFilter, PurchaseInput, PurchaseLineInput, purchase_lines,
    suppliers_of,
};
use crate::service::InventoryService;

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![
        list_purchases,
        create_purchase,
        get_purchase,
        update_purchase,
        close_purchase,
        receive_purchase,
    ]
    .with_state(service)
}

/// Goods to order.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PurchaseLineRequest {
    variant_id: Uuid,
    #[schema(minimum = 1, example = 100)]
    quantity: i64,
    /// What one costs, without the tax the shop gets back, in the smallest unit of the currency of the purchase.
    #[schema(minimum = 0, example = 45000)]
    unit_cost_minor: Option<i64>,
}

fn lines(lines: Vec<PurchaseLineRequest>) -> Vec<PurchaseLineInput> {
    let lines = lines.into_iter().map(|line| PurchaseLineInput {
        variant_id: line.variant_id,
        quantity: line.quantity,
        unit_cost_minor: line.unit_cost_minor,
    });
    lines.collect()
}

fn currency(raw: Option<String>) -> Result<Option<Currency>, Error> {
    let wrong = |_| {
        Error::validation(vec![FieldError::new(
            "currency",
            "invalid",
            "must be an ISO 4217 currency code such as `VND`",
        )])
    };
    raw.map(|raw| Currency::parse(&raw).map_err(wrong)).transpose()
}

/// Goods to order from a supplier for a warehouse.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreatePurchaseRequest {
    warehouse_id: Uuid,
    supplier_id: Option<Uuid>,
    /// ISO 4217 code of the costs; omitted: the currency of the shop.
    #[schema(example = "VND")]
    currency: Option<String>,
    /// Number of a document elsewhere, at most 100 characters.
    #[schema(example = "PO-2026-0041")]
    reference: Option<String>,
    /// At most 500 characters. Do not write personal data here.
    note: Option<String>,
    /// The day the goods should arrive.
    expected_on: Option<Date>,
    /// Your own key of this purchase, at most 100 letters, digits, `-`, `_`, `.` and `:`: the same key again for the same warehouse makes no
    /// second purchase and answers the one that is there.
    key: Option<String>,
    /// 1 to 200 lines, each variant once.
    #[schema(inline, min_items = 1, max_items = 200)]
    lines: Vec<PurchaseLineRequest>,
}

impl CreatePurchaseRequest {
    pub(crate) fn split(self) -> Result<(Uuid, Option<String>, PurchaseInput), Error> {
        let input = PurchaseInput {
            supplier_id: self.supplier_id,
            currency: currency(self.currency)?,
            reference: self.reference,
            note: self.note,
            expected_on: self.expected_on,
            lines: lines(self.lines),
        };
        Ok((self.warehouse_id, self.key, input))
    }
}

/// Everything that can change in an open purchase: it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePurchaseRequest {
    pub(crate) supplier_id: Option<Uuid>,
    /// ISO 4217 code of the costs; omitted: as it is. It cannot change once goods arrived.
    #[schema(example = "VND")]
    pub(crate) currency: Option<String>,
    pub(crate) reference: Option<String>,
    /// At most 500 characters. Do not write personal data here.
    pub(crate) note: Option<String>,
    pub(crate) expected_on: Option<Date>,
    /// 1 to 200 lines, each variant once. A variant of which some arrived has to stay, with at least that many.
    #[schema(inline, min_items = 1, max_items = 200)]
    pub(crate) lines: Vec<PurchaseLineRequest>,
}

impl UpdatePurchaseRequest {
    pub(crate) fn input(self) -> Result<PurchaseInput, Error> {
        Ok(PurchaseInput {
            supplier_id: self.supplier_id,
            currency: currency(self.currency)?,
            reference: self.reference,
            note: self.note,
            expected_on: self.expected_on,
            lines: lines(self.lines),
        })
    }
}

/// Goods that arrived.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArrivedLineRequest {
    /// Id of the line of the purchase. Name it once for each lot that arrived.
    line_id: Uuid,
    #[schema(minimum = 1, example = 40)]
    quantity: i64,
    /// Required when the variant is tracked by lot.
    #[schema(inline)]
    lot: Option<LotRequest>,
    /// What one cost, in the currency of the purchase; omitted: as agreed on the purchase. An AI agent, and any call over MCP, may not give
    /// it.
    #[schema(minimum = 0)]
    unit_cost_minor: Option<i64>,
    /// What these goods cost together, instead of `unit_cost_minor`: when the total of the bill does not divide evenly. Likewise only from a
    /// person.
    #[schema(minimum = 0)]
    total_cost_minor: Option<i64>,
    /// Serial numbers of these goods, at most one for each; the rest can be recorded later.
    serials: Option<Vec<String>>,
}

/// One delivery of a purchase.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceivePurchaseRequest {
    /// Number of the bill or delivery note, at most 100 characters; omitted: that of the purchase.
    pub(crate) reference: Option<String>,
    /// At most 500 characters. Do not write personal data here.
    pub(crate) note: Option<String>,
    /// For a purchase in another currency than the shop's: what one whole unit of it is worth, as a decimal number. An AI agent, and any call over MCP, may not send it.
    #[schema(example = "26345.5")]
    pub(crate) exchange_rate: Option<String>,
    /// Freight, unloading, import duty and other costs of getting the goods here, in the smallest unit of the shop's currency: shared out to the lines by value. An AI agent, and any call over MCP, may not send it.
    #[schema(minimum = 0)]
    pub(crate) extra_cost_minor: Option<i64>,
    /// `true`: also take in more than was ordered. Default `false`. An AI agent, and any call over MCP, may not send it.
    pub(crate) accept_more: Option<bool>,
    /// 1 to 200 lines: all are taken in, or none. What is not named has not arrived.
    #[schema(inline, min_items = 1, max_items = 200)]
    pub(crate) lines: Vec<ArrivedLineRequest>,
}

impl ReceivePurchaseRequest {
    pub(crate) fn input(self) -> Result<Arrival, Error> {
        let mut problems = Vec::new();
        let rate: Option<Result<Ratio, _>> =
            self.exchange_rate.as_deref().map(|raw| raw.trim().parse());
        let plain = self
            .exchange_rate
            .as_deref()
            .is_none_or(|raw| raw.trim().chars().all(|c| c.is_ascii_digit() || c == '.'));
        if matches!(rate, Some(Err(_))) || !plain {
            problems.push(FieldError::new(
                "exchange_rate",
                "invalid",
                "must be a decimal number such as `26345.5`",
            ));
        }
        let mut lines = Vec::new();
        for (at, line) in self.lines.into_iter().enumerate() {
            let cost = match (line.unit_cost_minor, line.total_cost_minor) {
                (Some(_), Some(_)) => {
                    problems.push(FieldError::new(
                        format!("lines.{at}.total_cost_minor"),
                        "not_allowed",
                        "must be left out when `unit_cost_minor` is given",
                    ));
                    None
                }
                (Some(minor), None) => Some(ArrivedCost::Each(minor)),
                (None, Some(minor)) => Some(ArrivedCost::Total(minor)),
                (None, None) => None,
            };
            lines.push(ArrivedLine {
                line_id: line.line_id,
                quantity: line.quantity,
                lot: line.lot.map(Into::into),
                cost,
                serials: line.serials.unwrap_or_default(),
            });
        }
        crate::errors::refuse(problems)?;
        Ok(Arrival {
            reference: self.reference,
            note: self.note,
            exchange_rate: rate.and_then(Result::ok),
            extra_cost_minor: self.extra_cost_minor,
            accept_more: self.accept_more.unwrap_or(false),
            lines,
        })
    }
}

/// A line of a purchase.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PurchaseLineResponse {
    id: Uuid,
    variant_id: Uuid,
    goods: Option<GoodsName>,
    /// How many were ordered.
    quantity: i64,
    /// How many arrived so far.
    received: i64,
    /// What one costs, in the currency of the purchase. Only for those with `inventory.costs.read`.
    unit_cost_minor: Option<i64>,
}

/// Who the goods are bought from.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PurchaseSupplier {
    id: Uuid,
    code: String,
    name: String,
}

/// Goods ordered from a supplier. What arrived is in the ledger, in movements with this `purchase_id`.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PurchaseResponse {
    id: Uuid,
    /// Unit of the warehouse.
    org_id: Uuid,
    warehouse_id: Uuid,
    supplier: Option<PurchaseSupplier>,
    /// `open`, `received` (everything arrived), `closed` (the rest is no longer expected) or `cancelled` (nothing arrived).
    status: String,
    /// ISO 4217 code of the costs.
    currency: String,
    reference: Option<String>,
    note: Option<String>,
    expected_on: Option<Date>,
    lines: Vec<PurchaseLineResponse>,
    created_by: Option<Uuid>,
    created_by_kind: String,
    created_at: Timestamp,
    closed_at: Option<Timestamp>,
    closed_by: Option<Uuid>,
    /// Version of the purchase: the `ETag` of the REST responses, without quotes. It changes with every delivery.
    #[schema(example = "1796112000000000")]
    version: String,
}

/// Các đơn kèm dòng, tên hàng, nhà cung cấp; giá chỉ cho người được xem. Số câu truy vấn không theo số đơn.
pub(crate) async fn responses(
    service: &InventoryService,
    tenant: &TenantContext,
    principal: &Principal,
    rows: Vec<Purchase>,
) -> Result<Vec<PurchaseResponse>, Error> {
    let read = tenant.db().read_latest();
    let mut lines = purchase_lines(&read, rows.iter().map(|row| row.id)).await?;
    let suppliers = suppliers_of(&read, &rows).await?;
    let variants = lines.values().flatten().map(|line| line.variant_id);
    let goods = Goods::load(service.catalog.as_ref(), tenant, variants).await?;
    let units = rows.iter().map(|row| row.org_id);
    let costs = service.units_with_costs(tenant, principal, units).await?;
    let rows = rows.into_iter().map(|row| {
        let sees = costs.contains(&row.org_id);
        let own = lines.remove(&row.id).unwrap_or_default().into_iter();
        let own = own.map(|line| PurchaseLineResponse {
            id: line.id,
            goods: goods.name(line.variant_id),
            variant_id: line.variant_id,
            quantity: line.quantity,
            received: line.received,
            unit_cost_minor: line.unit_cost_minor.filter(|_| sees),
        });
        let supplier = row.supplier_id.and_then(|id| suppliers.get(&id));
        PurchaseResponse {
            lines: own.collect(),
            supplier: supplier.map(|one| PurchaseSupplier {
                id: one.id,
                code: one.code.clone(),
                name: one.name.clone(),
            }),
            version: version(row.updated_at),
            id: row.id,
            org_id: row.org_id,
            warehouse_id: row.warehouse_id,
            status: row.status,
            currency: row.currency,
            reference: row.reference,
            note: row.note,
            expected_on: row.expected_on,
            created_by: row.created_by,
            created_by_kind: row.created_by_kind,
            created_at: row.created_at,
            closed_at: row.closed_at,
            closed_by: row.closed_by,
        }
    });
    Ok(rows.collect())
}

pub(crate) async fn response(
    service: &InventoryService,
    tenant: &TenantContext,
    principal: &Principal,
    row: Purchase,
) -> Result<PurchaseResponse, Error> {
    let mut answers = responses(service, tenant, principal, vec![row]).await?;
    answers.pop().ok_or_else(|| Error::internal("a purchase lost its answer"))
}

/// Which purchases to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PurchaseListQuery {
    warehouse_id: Option<Uuid>,
    supplier_id: Option<Uuid>,
    /// `open`, `received`, `closed` or `cancelled`.
    status: Option<String>,
    /// Exactly this reference.
    reference: Option<String>,
    /// Only open ones that should have arrived before this day. Today gives those that are late.
    expected_before: Option<Date>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
}

impl PurchaseListQuery {
    fn filter(self) -> Result<PurchaseFilter, Error> {
        purchase_filter(PurchaseFilter {
            org_id: self.org_id,
            warehouse_id: self.warehouse_id,
            supplier_id: self.supplier_id,
            status: self.status,
            reference: self.reference,
            expected_before: self.expected_before,
        })
    }
}

pub(crate) fn purchase_filter(filter: PurchaseFilter) -> Result<PurchaseFilter, Error> {
    let status = choice("status", filter.status, &purchase_status::ALL)?;
    Ok(PurchaseFilter { status, ..filter })
}

/// List purchases.
///
/// Requires `inventory.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/purchases",
    permission = "inventory.read",
    params(PurchaseListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of purchases.", body = Page<PurchaseResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_purchases(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<PurchaseListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<PurchaseResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list_purchases(&tenant, &principal, &filter.filter()?, &request).await?;
    let Page { data, pagination } = page;
    Ok(Page { data: responses(&service, &tenant, &principal, data).await?, pagination })
}

/// Order goods from a supplier.
///
/// Requires `inventory.purchase` at the unit of the warehouse. Nothing is sent to the supplier, and the stock does not change before the goods arrive. Retry
/// safely with a `key`, or with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/purchases",
    permission = "inventory.purchase",
    request_body = CreatePurchaseRequest,
    responses(
        (status = 201, description = "Ordered.", body = Data<PurchaseResponse>),
        (status = 404, description = "No warehouse (`inventory.warehouse_not_found`), supplier (`inventory.supplier_not_found`) or variant (`inventory.variant_not_found`) like that.", body = Problem),
        (status = 409, description = "The supplier is turned off (`inventory.supplier_off`); a variant has no stock of its own (`inventory.not_stocked`); the `key` was used for something else (`inventory.key_reused`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_purchase(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreatePurchaseRequest>,
) -> Result<Created<PurchaseResponse>, Error> {
    principal.may_attempt(&INVENTORY_PURCHASE)?;
    let (house, key, input) = input.split()?;
    let row = service.create_purchase(&tenant, &principal, house, key, input).await?;
    let id = row.id;
    let data = response(&service, &tenant, &principal, row).await?;
    Ok(Created::new(format!("/inventory/purchases/{id}"), data))
}

/// Get a purchase.
///
/// Requires `inventory.read` at the unit of the warehouse.
#[endpoint(
    get,
    path = "/purchases/{id}",
    permission = "inventory.read",
    params(("id" = Uuid, Path, description = "Id of the purchase.")),
    responses(
        (status = 200, description = "The purchase.", body = Data<PurchaseResponse>, etag),
        (status = 404, description = "No purchase with this id; code `inventory.purchase_not_found`.", body = Problem),
    )
)]
async fn get_purchase(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<PurchaseResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let row = service.get_purchase(&tenant, &principal, id).await?;
    let version = row.updated_at;
    Ok(Tagged { version, data: response(&service, &tenant, &principal, row).await? })
}

/// Change an open purchase.
///
/// Requires `inventory.purchase` at the unit of the warehouse and the `If-Match` header. What you send replaces everything. When nothing more is
/// expected afterwards, the purchase is `received`.
#[endpoint(
    put,
    path = "/purchases/{id}",
    permission = "inventory.purchase",
    params(("id" = Uuid, Path, description = "Id of the purchase."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    request_body = UpdatePurchaseRequest,
    responses(
        (status = 200, description = "The purchase.", body = Data<PurchaseResponse>, etag),
        (status = 404, description = "No purchase (`inventory.purchase_not_found`), supplier (`inventory.supplier_not_found`) or variant (`inventory.variant_not_found`) like that.", body = Problem),
        (status = 409, description = "The purchase is over (`inventory.purchase_closed`); more of a variant already arrived (`inventory.purchase_line_received`); its currency cannot change any more (`inventory.purchase_started`); the supplier is turned off (`inventory.supplier_off`); a variant has no stock of its own (`inventory.not_stocked`).", body = Problem),
        (status = 412, description = "The purchase changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_purchase(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdatePurchaseRequest>,
) -> Result<Tagged<PurchaseResponse>, Error> {
    principal.may_attempt(&INVENTORY_PURCHASE)?;
    let expected = if_match.required()?;
    let row = service.update_purchase(&tenant, &principal, id, input.input()?, expected).await?;
    let version = row.updated_at;
    Ok(Tagged { version, data: response(&service, &tenant, &principal, row).await? })
}

/// Stop waiting for the rest of a purchase.
///
/// Requires `inventory.purchase` at the unit of the warehouse and the `If-Match` header. When nothing arrived yet, this cancels it.
#[endpoint(
    post,
    path = "/purchases/{id}/close",
    permission = "inventory.purchase",
    params(("id" = Uuid, Path, description = "Id of the purchase."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    responses(
        (status = 200, description = "The purchase.", body = Data<PurchaseResponse>, etag),
        (status = 404, description = "No purchase with this id; code `inventory.purchase_not_found`.", body = Problem),
        (status = 409, description = "The purchase is over; code `inventory.purchase_closed`.", body = Problem),
        (status = 412, description = "The purchase changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn close_purchase(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<PurchaseResponse>, Error> {
    principal.may_attempt(&INVENTORY_PURCHASE)?;
    let expected = if_match.required()?;
    let row = service.close_purchase(&tenant, &principal, id, expected).await?;
    let version = row.updated_at;
    Ok(Tagged { version, data: response(&service, &tenant, &principal, row).await? })
}

/// Take in goods of a purchase.
///
/// Requires `inventory.write` at the unit of the warehouse and the `If-Match` header with the exact version, so that the same delivery sent twice comes in once.
/// Call it once for each delivery; the last one makes the purchase `received`. Receive what has arrived before you count it in a stock count, or it comes in twice.
/// When a price of the purchase you may not read makes a line cost more than this system takes, the goods come in and their cost, with `extra_cost_minor`, is unknown until it is set.
#[endpoint(
    post,
    path = "/purchases/{id}/receive",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the purchase."), ("If-Match" = String, Header, description = "The `version` you read; `*` is refused. Missing: `428`; it changed since: `412`.")),
    request_body = ReceivePurchaseRequest,
    responses(
        (status = 200, description = "The purchase. The lines of the delivery are in the ledger.", body = Data<PurchaseResponse>, etag),
        (status = 403, description = "An AI agent, or a call over MCP, takes in more than was ordered or says what the goods cost; code `inventory.needs_a_person`.", body = Problem),
        (status = 404, description = "No purchase with this id (`inventory.purchase_not_found`), or a variant that arrived is no longer in the catalog (`inventory.variant_not_found`).", body = Problem),
        (status = 409, description = "The purchase is over (`inventory.purchase_closed`); more arrived than was ordered (`inventory.over_delivered`); a lot is recorded with other dates (`inventory.lot_mismatch`); a serial number is already in stock (`inventory.serial_in_stock`); the stock would become too large (`inventory.quantity_too_large`).", body = Problem),
        (status = 412, description = "The purchase changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn receive_purchase(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<ReceivePurchaseRequest>,
) -> Result<Tagged<PurchaseResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let seen = exact(if_match.required()?)?;
    let (row, _) = service.receive_purchase(&tenant, &principal, id, input.input()?, seen).await?;
    let version = row.updated_at;
    Ok(Tagged { version, data: response(&service, &tenant, &principal, row).await? })
}
