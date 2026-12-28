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

use super::{choice, exact, version};
use crate::entity::{Transfer, TransferLine, transfer_status};
use crate::goods::{Goods, GoodsName};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_READ, INVENTORY_WRITE};
use crate::service::InventoryService;
use crate::settle::{FoundLine, Settling};
use crate::transfers::{
    Direction, ReceivedLine, Receiving, TransferInput, TransferLineInput, lines_of,
};

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![
        list_transfers,
        send_transfer,
        get_transfer,
        receive_transfer,
        cancel_transfer,
        settle_transfer,
    ]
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
    /// Serial numbers of these goods, at most one for each: these pieces are sent.
    serials: Option<Vec<String>>,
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
    /// Your own key of this transfer, at most 100 letters, digits, `-`, `_`, `.` and `:`: the same key again from the same warehouse sends nothing
    /// more and answers the transfer that is there.
    key: Option<String>,
    /// 1 to 200 lines: all are sent, or none.
    #[schema(inline, min_items = 1, max_items = 200)]
    lines: Vec<TransferLineRequest>,
}

impl SendTransferRequest {
    pub(crate) fn split(self) -> (Option<String>, TransferInput) {
        let input = self;
        let lines = input.lines.into_iter().map(|line| TransferLineInput {
            variant_id: line.variant_id,
            quantity: line.quantity,
            lot: line.lot,
            serials: line.serials.unwrap_or_default(),
        });
        let transfer = TransferInput {
            from_warehouse_id: input.from_warehouse_id,
            to_warehouse_id: input.to_warehouse_id,
            reference: input.reference,
            note: input.note,
            lines: lines.collect(),
        };
        (input.key, transfer)
    }
}

/// How many of a line arrived.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceivedLineRequest {
    /// Id of the line of the transfer.
    line_id: Uuid,
    /// How many of the line arrived now, 0 to those still on their way; more only with `accept_extra`.
    #[schema(minimum = 0)]
    received: i64,
    /// Which pieces arrived: needed when only some of the pieces sent with a serial number did.
    serials: Option<Vec<String>>,
}

/// What arrived.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceiveTransferRequest {
    /// The lines where less or more arrived than was sent. Those not named arrived in full; with `more_coming`, nothing of them arrived yet.
    #[schema(inline)]
    pub(crate) lines: Option<Vec<ReceivedLineRequest>>,
    /// `true`: the rest is still on its way, and the transfer stays open; then give the exact version, not `*`, so that a delivery sent twice comes in once. Default `false`: what is missing now is a discrepancy.
    pub(crate) more_coming: Option<bool>,
    /// `true`: also take in more than was sent; that is a discrepancy too. Default `false`. An AI agent, or a call over MCP, may not send it.
    pub(crate) accept_extra: Option<bool>,
}

impl From<ReceiveTransferRequest> for Receiving {
    fn from(input: ReceiveTransferRequest) -> Self {
        let lines = input.lines.unwrap_or_default().into_iter().map(|line| ReceivedLine {
            line_id: line.line_id,
            received: line.received,
            serials: line.serials.unwrap_or_default(),
        });
        Receiving {
            lines: lines.collect(),
            more_coming: input.more_coming.unwrap_or(false),
            accept_extra: input.accept_extra.unwrap_or(false),
        }
    }
}

/// Missing goods that turned up at the warehouse they left.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FoundLineRequest {
    /// Id of the line of the transfer.
    line_id: Uuid,
    /// 0 to the `missing` of the line.
    #[schema(minimum = 0)]
    quantity: i64,
    /// Which pieces were found: needed when only some of the missing pieces that have a serial number were.
    serials: Option<Vec<String>>,
}

/// Where the difference of a transfer went.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettleTransferRequest {
    /// Missing goods that turned up at the warehouse they left and go back into its stock. All others that are missing are lost.
    /// Do not name goods that a stock count posted since then already found on the shelf: they are in the stock and would come in twice
    /// (`inventory.corrected_since_sent` asks about that).
    #[schema(inline, max_items = 200)]
    pub(crate) returned: Option<Vec<FoundLineRequest>>,
    /// Whether to take what arrived too many out of the stock of the warehouse it left. `false`: that stock was corrected already, for example by a stock count, or the other warehouse counted
    /// wrong and corrects its own. Required when more arrived than was sent.
    pub(crate) deduct_extra: Option<bool>,
    /// `true`: the stock of the warehouse the goods left was corrected after they were sent (by a stock count, for example), and that correction did NOT cover
    /// the goods named here. Default `false`: such a correction is answered with `inventory.corrected_since_sent`.
    pub(crate) despite_correction: Option<bool>,
}

/// How to take goods back.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CancelTransferRequest {
    /// `true`: the stock of the warehouse the goods left was corrected after they were sent (by a stock count, for example), and that correction did NOT cover
    /// these goods. Default `false`: such a correction is answered with `inventory.corrected_since_sent`. Requires `inventory.adjust` at that warehouse;
    /// an AI agent, or a call over MCP, may not send it.
    pub(crate) despite_correction: Option<bool>,
}

impl From<SettleTransferRequest> for Settling {
    fn from(input: SettleTransferRequest) -> Self {
        let returned = input.returned.unwrap_or_default().into_iter().map(|line| FoundLine {
            line_id: line.line_id,
            quantity: line.quantity,
            serials: line.serials.unwrap_or_default(),
        });
        Settling {
            returned: returned.collect(),
            deduct_extra: input.deduct_extra,
            despite_correction: input.despite_correction.unwrap_or(false),
        }
    }
}

/// A line of a transfer: one lot of one variant.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TransferLineResponse {
    id: Uuid,
    variant_id: Uuid,
    goods: Option<GoodsName>,
    lot: Option<String>,
    expires_on: Option<Date>,
    /// How many were sent.
    quantity: i64,
    /// How many of them arrived so far; `null`: none were received yet.
    received: Option<i64>,
    /// How many more arrived than were sent.
    extra: i64,
    /// How many went back into the warehouse they left.
    returned: i64,
    /// How many were given up as lost, or handed over.
    lost: i64,
    /// How many are still on their way or, once the transfer is `received`, are missing.
    missing: i64,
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
    /// `in_transit` (what has not arrived is in no warehouse), `received`, `cancelled` (back where they came from) or `handed_over` (they left with a
    /// branch that became a tenant of its own).
    status: String,
    /// `true`: less or more arrived than was sent, and the warehouse the goods left has to say where the difference went.
    discrepancy: bool,
    reference: Option<String>,
    note: Option<String>,
    lines: Vec<TransferLineResponse>,
    created_by: Option<Uuid>,
    created_by_kind: String,
    sent_at: Timestamp,
    /// When it was received or cancelled.
    closed_at: Option<Timestamp>,
    closed_by: Option<Uuid>,
    /// When the difference was settled.
    settled_at: Option<Timestamp>,
    settled_by: Option<Uuid>,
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
        missing: line.missing(),
        goods: goods.name(line.variant_id),
        variant_id: line.variant_id,
        lot: Some(line.lot_code).filter(|code| !code.is_empty()),
        expires_on: line.expires_on,
        quantity: line.quantity,
        received: line.received,
        extra: line.extra,
        returned: line.returned,
        lost: line.lost,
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
        discrepancy: row.discrepancy,
        reference: row.reference,
        note: row.note,
        created_by: row.created_by,
        created_by_kind: row.created_by_kind,
        sent_at: row.sent_at,
        closed_at: row.closed_at,
        closed_by: row.closed_by,
        settled_at: row.settled_at,
        settled_by: row.settled_by,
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
    /// `in_transit`, `received`, `cancelled` or `handed_over`.
    status: Option<String>,
    /// `true`: only those with a difference to settle; `false`: only the others.
    discrepancy: Option<bool>,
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
    let (status, discrepancy) = (status.as_deref(), filter.discrepancy);
    let page = service
        .list_transfers(&tenant, &principal, direction, status, discrepancy, &request)
        .await?;
    let Page { data, pagination } = page;
    Ok(Page { data: responses(&service, &tenant, data).await?, pagination })
}

/// Send goods to another warehouse.
///
/// Requires `inventory.write` at the warehouse they leave. Send them here before they are gone when a stock count is running, or they leave the stock twice. They leave its stock at once and are in no warehouse until someone at the other end
/// receives them. Retry safely with a `key`, or with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/transfers",
    permission = "inventory.write",
    request_body = SendTransferRequest,
    responses(
        (status = 201, description = "Sent.", body = Data<TransferResponse>),
        (status = 404, description = "No warehouse you may use (`inventory.warehouse_not_found`), variant the other warehouse can have (`inventory.variant_not_found`) or lot (`inventory.lot_not_found`) like that.", body = Problem),
        (status = 409, description = "There are fewer goods than this sends (`inventory.not_on_hand`), they are held for orders (`inventory.held_for_orders`), the other warehouse is turned off (`inventory.warehouse_off`), the variant has no stock of its own (`inventory.not_stocked`); the pieces that leave must be named (`inventory.serials_required`) or are not there (`inventory.serial_not_here`); the `key` was used for something else (`inventory.key_reused`).", body = Problem),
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
    let (key, input) = input.split();
    let row = service.send_transfer(&tenant, &principal, key, input).await?;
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
/// Requires `inventory.write` at the warehouse they go to and the `If-Match` header. In one go, or in several with `more_coming`. When less or more arrived
/// than was sent, the transfer is `received` with a `discrepancy` until the warehouse the goods left settles it. Receive what has arrived BEFORE you count it
/// in a stock count, or it comes in twice.
#[endpoint(
    post,
    path = "/transfers/{id}/receive",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the transfer."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    request_body = ReceiveTransferRequest,
    responses(
        (status = 200, description = "The transfer.", body = Data<TransferResponse>, etag),
        (status = 403, description = "An AI agent, or a call over MCP, takes in more than was sent; code `inventory.needs_a_person`.", body = Problem),
        (status = 404, description = "No transfer with this id; code `inventory.transfer_not_found`.", body = Problem),
        (status = 409, description = "It was already received or cancelled (`inventory.transfer_closed`), a lot is recorded there with other dates (`inventory.lot_mismatch`), a serial number is already in stock (`inventory.serial_in_stock`), or the stock would become too large (`inventory.quantity_too_large`).", body = Problem),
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
    let mut expected = if_match.required()?;
    if input.more_coming == Some(true) {
        expected = Some(exact(expected)?);
    }
    let row = service.receive_transfer(&tenant, &principal, id, input.into(), expected).await?;
    Ok(Tagged { version: row.updated_at, data: response(&service, &tenant, row).await? })
}

/// Take back goods that are on their way.
///
/// Requires `inventory.write` at the warehouse they left and the `If-Match` header; also `inventory.adjust` there when some of the goods were received already, or
/// with `despite_correction`. What has not arrived returns to the lots it came from; when some was received already, the transfer is `received` with that part.
/// When a stock count posted since then already found the goods on the shelf, do not cancel (`inventory.corrected_since_sent` asks about that): they would be in
/// the stock twice. Have the transfer received with 0 of them instead, and settle it without naming them as returned. An AI agent, or a call over MCP,
/// may only cancel a transfer of which nothing was received; for the rest of another one it lets the warehouse receive and settle it.
/// A stock count that is still open asks to count these goods again.
#[endpoint(
    post,
    path = "/transfers/{id}/cancel",
    permission = "inventory.write",
    request_body(content = Option<CancelTransferRequest>, description = "Optional."),
    params(("id" = Uuid, Path, description = "Id of the transfer."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    responses(
        (status = 200, description = "The transfer.", body = Data<TransferResponse>, etag),
        (status = 404, description = "No transfer with this id; code `inventory.transfer_not_found`.", body = Problem),
        (status = 403, description = "The rest of a transfer that was received in part, or `despite_correction`: `inventory.adjust` is missing (`permission_denied`), or an AI agent or a call over MCP asks for it (`inventory.needs_a_person`).", body = Problem),
        (status = 409, description = "It was already received or cancelled (`inventory.transfer_closed`); the stock of the goods was corrected after they were sent (`inventory.corrected_since_sent`).", body = Problem),
        (status = 412, description = "The transfer changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn cancel_transfer(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    input: Option<ValidJson<CancelTransferRequest>>,
) -> Result<Tagged<TransferResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let expected = if_match.required()?;
    let despite = input.and_then(|ValidJson(input)| input.despite_correction).unwrap_or(false);
    let row = service.cancel_transfer(&tenant, &principal, id, despite, expected).await?;
    Ok(Tagged { version: row.updated_at, data: response(&service, &tenant, row).await? })
}

/// Settle the difference of a transfer.
///
/// Requires `inventory.adjust` at the warehouse the goods left and the `If-Match` header. Says where goods went that did not arrive: found and put back, or lost;
/// and whether goods that arrived too many are taken out of the stock they came from. Also for goods still on their way to a warehouse that
/// left with a branch which became a tenant of its own: what is not named as returned is handed over. It cannot be undone; a person has to approve what an AI
/// agent asks for. A stock count that is still open asks to count goods again whose stock this changed.
#[endpoint(
    post,
    path = "/transfers/{id}/settle",
    permission = "inventory.adjust", approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the transfer."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    request_body = SettleTransferRequest,
    responses(
        (status = 200, description = "The transfer.", body = Data<TransferResponse>, etag),
        (status = 404, description = "No transfer with this id; code `inventory.transfer_not_found`.", body = Problem),
        (status = 409, description = "Nothing waits to be settled (`inventory.nothing_to_settle`); there are fewer goods than arrived too many (`inventory.not_on_hand`), or they are held for orders (`inventory.held_for_orders`); one of them has a serial number, so correct that stock by hand (`inventory.serials_required`); the stock of the goods was corrected after they were sent (`inventory.corrected_since_sent`).", body = Problem),
        (status = 412, description = "The transfer changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn settle_transfer(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SettleTransferRequest>,
) -> Result<Tagged<TransferResponse>, Error> {
    principal.may_attempt(&INVENTORY_ADJUST)?;
    let expected = if_match.required()?;
    let row = service.settle_transfer(&tenant, &principal, id, input.into(), expected).await?;
    Ok(Tagged { version: row.updated_at, data: response(&service, &tenant, row).await? })
}
