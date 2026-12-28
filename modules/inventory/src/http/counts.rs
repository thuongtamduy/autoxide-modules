//! Endpoint kiểm kê.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{LotRequest, choice, version};
use crate::counts::{CountInput, CountLineInput, CountReason, ToCount};
use crate::entity::{Count, CountLine, count_status};
use crate::goods::{Goods, GoodsName};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_COUNT, INVENTORY_READ};
use crate::service::InventoryService;

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![
        list_counts,
        start_count,
        get_count,
        list_count_sheet,
        list_count_lines,
        set_count_lines,
        post_count,
        cancel_count,
    ]
    .with_state(service)
}

/// A stock count to start.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartCountRequest {
    pub(crate) warehouse_id: Uuid,
    /// Number of a document elsewhere, at most 100 characters.
    pub(crate) reference: Option<String>,
    /// At most 500 characters. Do not write personal data here.
    pub(crate) note: Option<String>,
    /// Only the goods at places that start with this, such as `A-03`; omitted: the whole warehouse.
    #[schema(example = "A-03")]
    pub(crate) location: Option<String>,
    /// `true`: a blind count. Those who may only count do not see what the ledger says, nor the difference, until it is posted. Default `false`.
    pub(crate) blind: Option<bool>,
}

impl StartCountRequest {
    pub(crate) fn split(self) -> (Uuid, CountInput) {
        let StartCountRequest { warehouse_id, reference, note, location, blind } = self;
        let blind = blind.unwrap_or(false);
        (warehouse_id, CountInput { reference, note, location, blind })
    }
}

/// What was counted of a variant, in one lot.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CountLineRequest {
    variant_id: Uuid,
    /// Required when the variant is tracked by lot. The dates only matter for a lot that is not recorded yet.
    #[schema(inline)]
    lot: Option<LotRequest>,
    /// How many are really there.
    #[schema(minimum = 0, example = 17)]
    counted: i64,
}

impl From<CountLineRequest> for CountLineInput {
    fn from(line: CountLineRequest) -> Self {
        CountLineInput {
            variant_id: line.variant_id,
            lot: line.lot.map(Into::into),
            counted: line.counted,
        }
    }
}

/// What was counted since the last time.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCountLinesRequest {
    /// 1 to 200 lines. A variant and lot that was counted before is replaced; the others stay. Send each part right after counting it: the
    /// difference is measured against the stock of this moment.
    #[schema(min_items = 1, max_items = 200)]
    pub(crate) lines: Vec<CountLineRequest>,
}

/// Why the count of a line differs from the ledger.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CountReasonRequest {
    /// Id of the line of the count.
    line_id: Uuid,
    /// `damage`, `loss`, `expired`, `found`, `internal_use`, `sample`, `correction`, `display` or `other`.
    #[schema(example = "loss")]
    reason: String,
}

/// How to post a stock count.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PostCountRequest {
    /// `true`: also when goods held for orders turn out to be missing; those orders will lack them. Default `false`.
    pub(crate) take_held: Option<bool>,
    /// Why lines differ, as far as it is known. A line not named goes into the ledger as `stock_count`: a difference nobody could explain.
    #[schema(inline, max_items = 1000)]
    pub(crate) reasons: Option<Vec<CountReasonRequest>>,
}

pub(crate) fn reasons(lines: Option<Vec<CountReasonRequest>>) -> Vec<CountReason> {
    let lines = lines.unwrap_or_default().into_iter();
    lines.map(|line| CountReason { line_id: line.line_id, reason: line.reason }).collect()
}

/// A stock count.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CountResponse {
    id: Uuid,
    org_id: Uuid,
    warehouse_id: Uuid,
    /// `open`, `posted` or `cancelled`.
    status: String,
    reference: Option<String>,
    note: Option<String>,
    /// Only goods at places that start with this; `null`: the whole warehouse.
    location: Option<String>,
    /// Those who may only count do not see what the ledger says.
    blind: bool,
    created_by: Option<Uuid>,
    created_by_kind: String,
    created_at: Timestamp,
    /// When it was posted or cancelled.
    closed_at: Option<Timestamp>,
    closed_by: Option<Uuid>,
    /// Version of the count: the `ETag` of the REST responses, without quotes. It changes with every line counted.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Count> for CountResponse {
    fn from(row: Count) -> Self {
        CountResponse {
            version: version(row.updated_at),
            id: row.id,
            org_id: row.org_id,
            warehouse_id: row.warehouse_id,
            status: row.status,
            reference: row.reference,
            note: row.note,
            location: row.location,
            blind: row.blind,
            created_by: row.created_by,
            created_by_kind: row.created_by_kind,
            created_at: row.created_at,
            closed_at: row.closed_at,
            closed_by: row.closed_by,
        }
    }
}

/// A line of a stock count.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CountLineResponse {
    id: Uuid,
    variant_id: Uuid,
    goods: Option<GoodsName>,
    lot: Option<String>,
    manufactured_on: Option<Date>,
    expires_on: Option<Date>,
    counted: i64,
    /// What the ledger said when this line was counted; `null`: the count is not posted yet, and you may only count or it is blind and you may not post it.
    expected: Option<i64>,
    /// `counted - expected`: what posting adds to the stock; `null` as for `expected`.
    difference: Option<i64>,
    /// Why it differs, once posted; `null`: nobody said.
    reason: Option<String>,
}

/// Goods to count: one lot of one variant.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ToCountResponse {
    lot_id: Uuid,
    variant_id: Uuid,
    goods: Option<GoodsName>,
    /// Where it lies in the warehouse.
    location: Option<String>,
    lot: Option<String>,
    manufactured_on: Option<Date>,
    expires_on: Option<Date>,
    /// It has a line in this count already.
    counted: bool,
    /// What the ledger says now; `null`: you may only count, or the count is blind and you may not post it.
    on_hand: Option<i64>,
}

/// Một trang của danh sách phải đếm, kèm tên hàng.
pub(crate) async fn sheet_page(
    service: &InventoryService,
    tenant: &TenantContext,
    page: Page<ToCount>,
    sees_stock: bool,
) -> Result<Page<ToCountResponse>, Error> {
    let variants = page.data.iter().map(|one| one.lot.variant_id);
    let goods = Goods::load(service.catalog.as_ref(), tenant, variants).await?;
    Ok(page.map(|one| ToCountResponse {
        lot_id: one.lot.id,
        variant_id: one.lot.variant_id,
        goods: goods.name(one.lot.variant_id),
        location: one.location,
        lot: Some(one.lot.code).filter(|code| !code.is_empty()),
        manufactured_on: one.lot.manufactured_on,
        expires_on: one.lot.expires_on,
        counted: one.counted,
        on_hand: sees_stock.then_some(one.lot.on_hand),
    }))
}

/// Các dòng kèm tên hàng.
pub(crate) async fn line_page(
    service: &InventoryService,
    tenant: &TenantContext,
    page: Page<CountLine>,
    sees_ledger: bool,
) -> Result<Page<CountLineResponse>, Error> {
    let variants = page.data.iter().map(|line| line.variant_id);
    let goods = Goods::load(service.catalog.as_ref(), tenant, variants).await?;
    Ok(page.map(|line| CountLineResponse {
        id: line.id,
        variant_id: line.variant_id,
        goods: goods.name(line.variant_id),
        lot: Some(line.lot_code).filter(|code| !code.is_empty()),
        manufactured_on: line.manufactured_on,
        expires_on: line.expires_on,
        counted: line.counted,
        expected: sees_ledger.then_some(line.expected),
        difference: sees_ledger.then_some(line.counted - line.expected),
        reason: line.reason,
    }))
}

/// Which stock counts to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CountListQuery {
    warehouse_id: Option<Uuid>,
    /// `open`, `posted` or `cancelled`.
    status: Option<String>,
}

pub(crate) fn count_status_filter(status: Option<String>) -> Result<Option<String>, Error> {
    choice("status", status, &count_status::ALL)
}

/// List stock counts.
///
/// Requires `inventory.read`, `inventory.count` or `inventory.adjust`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/counts",
    permission = ["inventory.read", "inventory.count", "inventory.adjust"],
    params(CountListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of stock counts.", body = Page<CountResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_counts(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<CountListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<CountResponse>, Error> {
    may_open(&principal)?;
    let request = PageRequest::try_from(page)?;
    let status = count_status_filter(filter.status)?;
    let house = filter.warehouse_id;
    let page = service.list_counts(&tenant, &principal, house, status.as_deref(), &request).await?;
    Ok(page.map(Into::into))
}

/// Start a stock count.
///
/// Requires `inventory.count` or `inventory.adjust` at the unit of the warehouse. Goods can be sold and received while you count. Count everything that is in the
/// warehouse, also what was already taken off the shelf for an order that has not left. First write down what came in and what left: goods that are counted before
/// their receipt, purchase or transfer is posted are added a second time by it, and goods that left before the count but are posted after it leave twice.
/// The system cannot tell that from goods that moved after the count.
#[endpoint(
    post,
    path = "/counts",
    permission = ["inventory.count", "inventory.adjust"],
    request_body = StartCountRequest,
    responses(
        (status = 201, description = "Started.", body = Data<CountResponse>),
        (status = 404, description = "No warehouse with this id; code `inventory.warehouse_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn start_count(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<StartCountRequest>,
) -> Result<Created<CountResponse>, Error> {
    may_count(&principal)?;
    let (warehouse_id, input) = input.split();
    let row = service.start_count(&tenant, &principal, warehouse_id, input).await?;
    Ok(Created::new(format!("/inventory/counts/{}", row.id), row.into()))
}

/// Get a stock count.
///
/// Requires `inventory.read`, `inventory.count` or `inventory.adjust` at the unit of the warehouse. Its lines: `GET /inventory/counts/{id}/lines`.
#[endpoint(
    get,
    path = "/counts/{id}",
    permission = ["inventory.read", "inventory.count", "inventory.adjust"],
    params(("id" = Uuid, Path, description = "Id of the stock count.")),
    responses(
        (status = 200, description = "The stock count.", body = Data<CountResponse>, etag),
        (status = 404, description = "No stock count with this id; code `inventory.count_not_found`.", body = Problem),
    )
)]
async fn get_count(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CountResponse>, Error> {
    may_open(&principal)?;
    let row = service.get_count(&tenant, &principal, id).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// List what was counted.
///
/// Requires `inventory.read`, `inventory.count` or `inventory.adjust` at the unit of the warehouse. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/counts/{id}/lines",
    permission = ["inventory.read", "inventory.count", "inventory.adjust"],
    params(("id" = Uuid, Path, description = "Id of the stock count."), PageQuery),
    responses(
        (status = 200, description = "One page of lines.", body = Page<CountLineResponse>),
        (status = 404, description = "No stock count with this id; code `inventory.count_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_count_lines(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<CountLineResponse>, Error> {
    may_open(&principal)?;
    let request = PageRequest::try_from(page)?;
    let (row, page) = service.list_count_lines(&tenant, &principal, id, &request).await?;
    let sees = service.sees_ledger(&tenant, &principal, &row).await?;
    line_page(&service, &tenant, page, sees).await
}

/// Người đếm hay người chốt.
pub(crate) fn may_count(principal: &Principal) -> Result<(), Error> {
    principal.may_attempt(&INVENTORY_COUNT).or_else(|_| principal.may_attempt(&INVENTORY_ADJUST))
}

/// Người mở xem được một phiếu kiểm.
pub(crate) fn may_open(principal: &Principal) -> Result<(), Error> {
    may_count(principal).or_else(|_| principal.may_attempt(&INVENTORY_READ))
}

/// List what there is to count.
///
/// Requires `inventory.read`, `inventory.count` or `inventory.adjust` at the unit of the warehouse. The lots the ledger has at the place of the count. Record anything else
/// you find too. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/counts/{id}/sheet",
    permission = ["inventory.read", "inventory.count", "inventory.adjust"],
    params(("id" = Uuid, Path, description = "Id of the stock count."), PageQuery),
    responses(
        (status = 200, description = "One page of lots.", body = Page<ToCountResponse>),
        (status = 404, description = "No stock count with this id; code `inventory.count_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_count_sheet(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ToCountResponse>, Error> {
    may_open(&principal)?;
    let request = PageRequest::try_from(page)?;
    let (row, page) = service.list_count_sheet(&tenant, &principal, id, &request).await?;
    let sees = service.sees_stock(&tenant, &principal, &row).await?;
    sheet_page(&service, &tenant, page, sees).await
}

/// Record what was counted.
///
/// Requires `inventory.count` or `inventory.adjust` at the unit of the warehouse and the `If-Match` header. Nothing changes in the stock until the count is
/// posted.
#[endpoint(
    put,
    path = "/counts/{id}/lines",
    permission = ["inventory.count", "inventory.adjust"],
    params(("id" = Uuid, Path, description = "Id of the stock count."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone added lines since: `412`.")),
    request_body = SetCountLinesRequest,
    responses(
        (status = 200, description = "The stock count.", body = Data<CountResponse>, etag),
        (status = 404, description = "No stock count (`inventory.count_not_found`) or variant (`inventory.variant_not_found`) with this id.", body = Problem),
        (status = 409, description = "The count is over (`inventory.count_closed`) or full (`inventory.count_full`), or the variant has no stock of its own (`inventory.not_stocked`).", body = Problem),
        (status = 412, description = "The count changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_count_lines(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetCountLinesRequest>,
) -> Result<Tagged<CountResponse>, Error> {
    may_count(&principal)?;
    let expected = if_match.required()?;
    let lines = input.lines.into_iter().map(Into::into).collect();
    let row = service.set_count_lines(&tenant, &principal, id, lines, expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Post a stock count.
///
/// Requires `inventory.adjust` at the unit of the warehouse and the `If-Match` header. The difference of every line goes into the ledger; what
/// was sold or received since a line was counted stays counted. Variants that were not counted do not change. An AI agent's call waits for a person's
/// approval.
#[endpoint(
    post,
    path = "/counts/{id}/post",
    permission = "inventory.adjust", approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the stock count."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone added lines since: `412`.")),
    request_body = PostCountRequest,
    responses(
        (status = 200, description = "The stock count.", body = Data<CountResponse>, etag),
        (status = 404, description = "No stock count with this id; code `inventory.count_not_found`.", body = Problem),
        (status = 409, description = "The count is over (`inventory.count_closed`) or empty (`inventory.count_empty`); goods held for orders are missing (`inventory.held_for_orders`); more is missing than is left now, count the line again (`inventory.not_on_hand`); a line was corrected in another way since it was counted, also by settling or cancelling a transfer, count it again (`inventory.corrected_since_counted`); a lot is recorded with other dates (`inventory.lot_mismatch`); fewer goods were counted than have a serial number, correct those by hand first (`inventory.serials_required`).", body = Problem),
        (status = 412, description = "The count changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid, or a new lot lacks its expiry date; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn post_count(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<PostCountRequest>,
) -> Result<Tagged<CountResponse>, Error> {
    principal.may_attempt(&INVENTORY_ADJUST)?;
    let expected = if_match.required()?;
    let take_held = input.take_held.unwrap_or(false);
    let reasons = reasons(input.reasons);
    let row = service.post_count(&tenant, &principal, id, take_held, reasons, expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Cancel a stock count.
///
/// Requires `inventory.adjust` at the unit of the warehouse and the `If-Match` header. The stock does not change.
#[endpoint(
    post,
    path = "/counts/{id}/cancel",
    permission = "inventory.adjust",
    params(("id" = Uuid, Path, description = "Id of the stock count."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    responses(
        (status = 200, description = "The stock count.", body = Data<CountResponse>, etag),
        (status = 404, description = "No stock count with this id; code `inventory.count_not_found`.", body = Problem),
        (status = 409, description = "The count is over; code `inventory.count_closed`.", body = Problem),
        (status = 412, description = "The count changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn cancel_count(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<CountResponse>, Error> {
    principal.may_attempt(&INVENTORY_ADJUST)?;
    let expected = if_match.required()?;
    let row = service.cancel_count(&tenant, &principal, id, expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}
