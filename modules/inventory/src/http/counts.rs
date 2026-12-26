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
use crate::counts::CountLineInput;
use crate::entity::{Count, CountLine, count_status};
use crate::goods::{Goods, GoodsName};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_READ};
use crate::service::InventoryService;

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![
        list_counts,
        start_count,
        get_count,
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

/// How to post a stock count.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PostCountRequest {
    /// `true`: also when goods held for orders turn out to be missing; those orders will lack them. Default `false`.
    take_held: Option<bool>,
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
    /// What the ledger said when this line was counted.
    expected: i64,
    /// `counted - expected`: what posting adds to the stock.
    difference: i64,
}

/// Các dòng kèm tên hàng.
pub(crate) async fn line_page(
    service: &InventoryService,
    tenant: &TenantContext,
    page: Page<CountLine>,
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
        expected: line.expected,
        difference: line.counted - line.expected,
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
/// Requires `inventory.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/counts",
    permission = "inventory.read",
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
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let status = count_status_filter(filter.status)?;
    let house = filter.warehouse_id;
    let page = service.list_counts(&tenant, &principal, house, status.as_deref(), &request).await?;
    Ok(page.map(Into::into))
}

/// Start a stock count.
///
/// Requires `inventory.adjust` at the unit of the warehouse. Goods can be sold and received while you count.
#[endpoint(
    post,
    path = "/counts",
    permission = "inventory.adjust",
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
    principal.may_attempt(&INVENTORY_ADJUST)?;
    let StartCountRequest { warehouse_id, reference, note } = input;
    let row = service.start_count(&tenant, &principal, warehouse_id, reference, note).await?;
    Ok(Created::new(format!("/inventory/counts/{}", row.id), row.into()))
}

/// Get a stock count.
///
/// Requires `inventory.read` at the unit of the warehouse. Its lines: `GET /inventory/counts/{id}/lines`.
#[endpoint(
    get,
    path = "/counts/{id}",
    permission = "inventory.read",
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
    principal.may_attempt(&INVENTORY_READ)?;
    let row = service.get_count(&tenant, &principal, id).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// List what was counted.
///
/// Requires `inventory.read` at the unit of the warehouse. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/counts/{id}/lines",
    permission = "inventory.read",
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
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list_count_lines(&tenant, &principal, id, &request).await?;
    line_page(&service, &tenant, page).await
}

/// Record what was counted.
///
/// Requires `inventory.adjust` at the unit of the warehouse and the `If-Match` header. Nothing changes in the stock until the count is posted.
#[endpoint(
    put,
    path = "/counts/{id}/lines",
    permission = "inventory.adjust",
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
    principal.may_attempt(&INVENTORY_ADJUST)?;
    let expected = if_match.required()?;
    let lines = input.lines.into_iter().map(Into::into).collect();
    let row = service.set_count_lines(&tenant, &principal, id, lines, expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Post a stock count.
///
/// Requires `inventory.adjust` at the unit of the warehouse and the `If-Match` header. The difference of every line goes into the ledger; what
/// was sold or received since a line was counted stays counted. Variants that were not counted do not change.
#[endpoint(
    post,
    path = "/counts/{id}/post",
    permission = "inventory.adjust",
    params(("id" = Uuid, Path, description = "Id of the stock count."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone added lines since: `412`.")),
    request_body = PostCountRequest,
    responses(
        (status = 200, description = "The stock count.", body = Data<CountResponse>, etag),
        (status = 404, description = "No stock count with this id; code `inventory.count_not_found`.", body = Problem),
        (status = 409, description = "The count is over (`inventory.count_closed`) or empty (`inventory.count_empty`); goods held for orders are missing (`inventory.held_for_orders`); more is missing than is left now, count the line again (`inventory.not_on_hand`); a line was corrected in another way since it was counted, count it again (`inventory.corrected_since_counted`); a lot is recorded with other dates (`inventory.lot_mismatch`).", body = Problem),
        (status = 412, description = "The count changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A new lot lacks its expiry date; see `errors`.", body = Problem),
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
    let row = service.post_count(&tenant, &principal, id, take_held, expected).await?;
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
