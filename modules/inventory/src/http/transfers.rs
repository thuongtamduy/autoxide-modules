//! Endpoint chuyển kho.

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

use super::{choice, version};
use crate::entity::{Transfer, TransferLine, transfer_status};
use crate::goods::{Goods, GoodsName};
use crate::permissions::{INVENTORY_READ, INVENTORY_WRITE};
use crate::service::InventoryService;
use crate::transfers::{Direction, ReceivedLine, TransferInput, TransferLineInput, lines_of};

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![list_transfers, send_transfer, get_transfer, receive_transfer, cancel_transfer]
        .with_state(service)
}

/// Goods to send.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransferLineRequest {
    variant_id: Uuid,
    #[schema(minimum = 1, example = 12)]
    quantity: i64,
    /// Number of the lot; omitted: the lot that expires first goes first.
    lot: Option<String>,
}

/// Goods to send from one warehouse to another.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SendTransferRequest {
    from_warehouse_id: Uuid,
    /// One of `GET /inventory/transfer-destinations`.
    to_warehouse_id: Uuid,
    /// Number of a document elsewhere, at most 100 characters.
    reference: Option<String>,
    /// At most 500 characters. Do not write personal data here.
    note: Option<String>,
    /// 1 to 200 lines: all are sent, or none.
    #[schema(inline, min_items = 1, max_items = 200)]
    lines: Vec<TransferLineRequest>,
}

impl From<SendTransferRequest> for TransferInput {
    fn from(input: SendTransferRequest) -> Self {
        let lines = input.lines.into_iter().map(|line| TransferLineInput {
            variant_id: line.variant_id,
            quantity: line.quantity,
            lot: line.lot,
        });
        TransferInput {
            from_warehouse_id: input.from_warehouse_id,
            to_warehouse_id: input.to_warehouse_id,
            reference: input.reference,
            note: input.note,
            lines: lines.collect(),
        }
    }
}

/// How many of a line arrived.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceivedLineRequest {
    /// Id of the line of the transfer.
    line_id: Uuid,
    /// 0 to the quantity sent. What is missing stays on the transfer and enters no warehouse.
    #[schema(minimum = 0)]
    received: i64,
}

/// What arrived.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceiveTransferRequest {
    /// Only the lines where less arrived than was sent; the others arrived in full.
    #[schema(inline)]
    lines: Option<Vec<ReceivedLineRequest>>,
}

pub(crate) fn received(lines: Option<Vec<ReceivedLineRequest>>) -> Vec<ReceivedLine> {
    let lines = lines.unwrap_or_default().into_iter();
    lines.map(|line| ReceivedLine { line_id: line.line_id, received: line.received }).collect()
}

/// A line of a transfer: one lot of one variant.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TransferLineResponse {
    id: Uuid,
    variant_id: Uuid,
    goods: Option<GoodsName>,
    lot: Option<String>,
    expires_on: Option<Date>,
    quantity: i64,
    /// How many arrived; `null`: not received.
    received: Option<i64>,
}

/// Goods sent from one warehouse to another.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TransferResponse {
    id: Uuid,
    /// Unit of the warehouse the goods leave.
    org_id: Uuid,
    from_warehouse_id: Uuid,
    to_warehouse_id: Uuid,
    /// Unit of the warehouse the goods go to.
    to_org_id: Uuid,
    /// `in_transit` (in no warehouse), `received` or `cancelled` (back where they came from).
    status: String,
    reference: Option<String>,
    note: Option<String>,
    lines: Vec<TransferLineResponse>,
    created_by: Option<Uuid>,
    created_by_kind: String,
    sent_at: Timestamp,
    /// When it was received or cancelled.
    closed_at: Option<Timestamp>,
    closed_by: Option<Uuid>,
    /// Version of the transfer: the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

/// Các phiếu kèm dòng và tên hàng. Số câu truy vấn không theo số phiếu.
pub(crate) async fn responses(
    service: &InventoryService,
    tenant: &TenantContext,
    rows: Vec<Transfer>,
) -> Result<Vec<TransferResponse>, Error> {
    let read = tenant.db().read_latest();
    let mut lines = lines_of(&read, rows.iter().map(|row| row.id)).await?;
    let variants = lines.values().flatten().map(|line| line.variant_id);
    let goods = Goods::load(service.catalog.as_ref(), tenant, variants).await?;
    let line = |line: TransferLine| TransferLineResponse {
        id: line.id,
        goods: goods.name(line.variant_id),
        variant_id: line.variant_id,
        lot: Some(line.lot_code).filter(|code| !code.is_empty()),
        expires_on: line.expires_on,
        quantity: line.quantity,
        received: line.received,
    };
    let rows = rows.into_iter().map(|row| TransferResponse {
        lines: lines.remove(&row.id).unwrap_or_default().into_iter().map(line).collect(),
        version: version(row.updated_at),
        id: row.id,
        org_id: row.org_id,
        from_warehouse_id: row.from_warehouse_id,
        to_warehouse_id: row.to_warehouse_id,
        to_org_id: row.to_org_id,
        status: row.status,
        reference: row.reference,
        note: row.note,
        created_by: row.created_by,
        created_by_kind: row.created_by_kind,
        sent_at: row.sent_at,
        closed_at: row.closed_at,
        closed_by: row.closed_by,
    });
    Ok(rows.collect())
}

pub(crate) async fn response(
    service: &InventoryService,
    tenant: &TenantContext,
    row: Transfer,
) -> Result<TransferResponse, Error> {
    let mut answers = responses(service, tenant, vec![row]).await?;
    answers.pop().ok_or_else(|| Error::internal("a transfer lost its answer"))
}

/// Which transfers to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct TransferListQuery {
    /// `incoming` (the default): to warehouses you may see; `outgoing`: from them.
    direction: Option<String>,
    /// `in_transit`, `received` or `cancelled`.
    status: Option<String>,
}

/// Bộ lọc danh sách phiếu chuyển.
pub(crate) fn transfer_filter(
    direction: Option<String>,
    status: Option<String>,
) -> Result<(Direction, Option<String>), Error> {
    let direction = choice("direction", direction, &["incoming", "outgoing"])?;
    let direction = match direction.as_deref() {
        Some("outgoing") => Direction::Outgoing,
        _ => Direction::Incoming,
    };
    Ok((direction, choice("status", status, &transfer_status::ALL)?))
}

/// List transfers between warehouses.
///
/// Requires `inventory.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/transfers",
    permission = "inventory.read",
    params(TransferListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of transfers.", body = Page<TransferResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_transfers(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<TransferListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<TransferResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let (direction, status) = transfer_filter(filter.direction, filter.status)?;
    let page =
        service.list_transfers(&tenant, &principal, direction, status.as_deref(), &request).await?;
    let Page { data, pagination } = page;
    Ok(Page { data: responses(&service, &tenant, data).await?, pagination })
}

/// Send goods to another warehouse.
///
/// Requires `inventory.write` at the warehouse they leave. They leave its stock at once and are in no warehouse until someone at the other end
/// receives them. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/transfers",
    permission = "inventory.write",
    request_body = SendTransferRequest,
    responses(
        (status = 201, description = "Sent.", body = Data<TransferResponse>),
        (status = 404, description = "No warehouse you may use (`inventory.warehouse_not_found`), variant the other warehouse can have (`inventory.variant_not_found`) or lot (`inventory.lot_not_found`) like that.", body = Problem),
        (status = 409, description = "There are fewer goods than this sends (`inventory.not_on_hand`), they are held for orders (`inventory.held_for_orders`), the other warehouse is turned off (`inventory.warehouse_off`), or the variant has no stock of its own (`inventory.not_stocked`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn send_transfer(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<SendTransferRequest>,
) -> Result<Created<TransferResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let row = service.send_transfer(&tenant, &principal, input.into()).await?;
    let id = row.id;
    let data = response(&service, &tenant, row).await?;
    Ok(Created::new(format!("/inventory/transfers/{id}"), data))
}

/// Get a transfer.
///
/// Requires `inventory.read` at either warehouse.
#[endpoint(
    get,
    path = "/transfers/{id}",
    permission = "inventory.read",
    params(("id" = Uuid, Path, description = "Id of the transfer.")),
    responses(
        (status = 200, description = "The transfer.", body = Data<TransferResponse>, etag),
        (status = 404, description = "No transfer with this id; code `inventory.transfer_not_found`.", body = Problem),
    )
)]
async fn get_transfer(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<TransferResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let row = service.get_transfer(&tenant, &principal, id).await?;
    Ok(Tagged { version: row.updated_at, data: response(&service, &tenant, row).await? })
}

/// Receive goods from another warehouse.
///
/// Requires `inventory.write` at the warehouse they go to and the `If-Match` header.
#[endpoint(
    post,
    path = "/transfers/{id}/receive",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the transfer."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    request_body = ReceiveTransferRequest,
    responses(
        (status = 200, description = "The transfer.", body = Data<TransferResponse>, etag),
        (status = 404, description = "No transfer with this id; code `inventory.transfer_not_found`.", body = Problem),
        (status = 409, description = "It was already received or cancelled (`inventory.transfer_closed`), or a lot is recorded there with other dates (`inventory.lot_mismatch`).", body = Problem),
        (status = 412, description = "The transfer changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn receive_transfer(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<ReceiveTransferRequest>,
) -> Result<Tagged<TransferResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let expected = if_match.required()?;
    let lines = received(input.lines);
    let row = service.receive_transfer(&tenant, &principal, id, lines, expected).await?;
    Ok(Tagged { version: row.updated_at, data: response(&service, &tenant, row).await? })
}

/// Take back goods that are on their way.
///
/// Requires `inventory.write` at the warehouse they left and the `If-Match` header. They return to the lots they came from.
#[endpoint(
    post,
    path = "/transfers/{id}/cancel",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the transfer."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    responses(
        (status = 200, description = "The transfer.", body = Data<TransferResponse>, etag),
        (status = 404, description = "No transfer with this id; code `inventory.transfer_not_found`.", body = Problem),
        (status = 409, description = "It was already received or cancelled; code `inventory.transfer_closed`.", body = Problem),
        (status = 412, description = "The transfer changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn cancel_transfer(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<TransferResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let expected = if_match.required()?;
    let row = service.cancel_transfer(&tenant, &principal, id, expected).await?;
    Ok(Tagged { version: row.updated_at, data: response(&service, &tenant, row).await? })
}
