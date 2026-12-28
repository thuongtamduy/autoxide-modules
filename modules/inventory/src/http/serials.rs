//! Endpoint số sê-ri.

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
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{LotRequest, choice};
use crate::entity::{Serial, SerialMove, serial_state};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_READ, INVENTORY_WRITE};
use crate::serials::{NamedPieces, SerialFilter};
use crate::service::InventoryService;

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![list_serials, list_serial_moves, register_serials, remove_serials, pick_serials]
        .with_state(service)
}

/// One piece of goods, seen from one warehouse. A piece that was moved has an entry in each warehouse it was in.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SerialResponse {
    id: Uuid,
    org_id: Uuid,
    warehouse_id: Uuid,
    variant_id: Uuid,
    lot_id: Uuid,
    /// The serial number.
    #[schema(example = "SN-0001")]
    code: String,
    /// `in_stock`, `in_transit` (on its way to another warehouse), `moved` (there now), `sold` (left with `hold_id`) or `gone` (issued, broken, lost,
    /// or the number was a mistake).
    state: String,
    /// The hold it was picked for, or left with.
    hold_id: Option<Uuid>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl From<Serial> for SerialResponse {
    fn from(row: Serial) -> Self {
        SerialResponse {
            id: row.id,
            org_id: row.org_id,
            warehouse_id: row.warehouse_id,
            variant_id: row.variant_id,
            lot_id: row.lot_id,
            code: row.code,
            state: row.state,
            hold_id: row.hold_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// One step in the life of a piece.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SerialMoveResponse {
    id: Uuid,
    /// Its state from then on, as in the serial number.
    state: String,
    /// Id of the movement, hold or transfer it went with; `null`: the number was recorded or removed.
    source_id: Option<Uuid>,
    created_at: Timestamp,
}

impl From<SerialMove> for SerialMoveResponse {
    fn from(row: SerialMove) -> Self {
        SerialMoveResponse {
            id: row.id,
            state: row.state,
            source_id: row.source_id,
            created_at: row.created_at,
        }
    }
}

/// Serial numbers of goods that are in a warehouse.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisterSerialsRequest {
    pub(crate) warehouse_id: Uuid,
    pub(crate) variant_id: Uuid,
    /// Which lot; omitted: goods not tracked by lot.
    #[schema(inline)]
    pub(crate) lot: Option<LotRequest>,
    /// 1 to 200 numbers of at most 64 characters. Upper and lower case are the same.
    #[schema(min_items = 1, max_items = 200)]
    pub(crate) serials: Vec<String>,
}

/// Serial numbers that were recorded by mistake.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveSerialsRequest {
    pub(crate) warehouse_id: Uuid,
    pub(crate) variant_id: Uuid,
    /// 1 to 200 numbers.
    #[schema(min_items = 1, max_items = 200)]
    pub(crate) serials: Vec<String>,
}

/// What is left to record.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RegisteredResponse {
    /// How many of the goods in the lot still have no serial number.
    pub(crate) without_serial: i64,
}

/// What was removed.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RemovedResponse {
    pub(crate) removed: i64,
}

/// What was picked.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PickedResponse {
    /// How many pieces are now picked for the order in this warehouse.
    pub(crate) picked: i64,
}

/// Pieces of one variant.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PiecesRequest {
    variant_id: Uuid,
    /// At most as many as the order holds, and at most 5000.
    #[schema(max_items = 5000)]
    serials: Vec<String>,
}

pub(crate) fn pieces(lines: Vec<PiecesRequest>) -> Vec<NamedPieces> {
    let lines = lines.into_iter();
    lines.map(|line| NamedPieces { variant_id: line.variant_id, codes: line.serials }).collect()
}

/// The pieces that go with an order.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[validate(max_items = 5000)]
pub(crate) struct PickSerialsRequest {
    /// The warehouse they are in.
    pub(crate) warehouse_id: Uuid,
    /// Replaces everything picked for the order in this warehouse before; empty: nothing is picked.
    #[schema(inline, max_items = 200)]
    pub(crate) lines: Vec<PiecesRequest>,
}

/// Which serial numbers to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct SerialListQuery {
    warehouse_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    /// `in_stock`, `in_transit`, `moved`, `sold` or `gone`.
    state: Option<String>,
    /// Exactly this serial number.
    code: Option<String>,
    /// Picked for this hold, or left with it.
    hold_id: Option<Uuid>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
}

impl SerialListQuery {
    fn filter(self) -> Result<SerialFilter, Error> {
        let SerialListQuery { warehouse_id, variant_id, state, code, hold_id, org_id } = self;
        serial_filter(SerialFilter { org_id, warehouse_id, variant_id, state, code, hold_id })
    }
}

pub(crate) fn serial_filter(filter: SerialFilter) -> Result<SerialFilter, Error> {
    let state = choice("state", filter.state, &serial_state::ALL)?;
    Ok(SerialFilter { state, ..filter })
}

/// List serial numbers.
///
/// Requires `inventory.read`. `code` answers where a piece is and which order it left with. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/serials",
    permission = "inventory.read",
    params(SerialListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of serial numbers.", body = Page<SerialResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_serials(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<SerialListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<SerialResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list_serials(&tenant, &principal, &filter.filter()?, &request).await?;
    Ok(page.map(Into::into))
}

/// List what happened to a piece in a warehouse.
///
/// Requires `inventory.read` at the unit of the warehouse. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/serials/{id}/moves",
    permission = "inventory.read",
    params(("id" = Uuid, Path, description = "Id of the serial number."), PageQuery),
    responses(
        (status = 200, description = "One page of steps.", body = Page<SerialMoveResponse>),
        (status = 404, description = "No serial number with this id; code `inventory.serial_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_serial_moves(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<SerialMoveResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list_serial_moves(&tenant, &principal, id, &request).await?;
    Ok(page.map(Into::into))
}

/// Record serial numbers of goods that are in stock.
///
/// Requires `inventory.write` at the unit of the warehouse. The stock does not change. Once every piece of a lot has a number, goods leave it only with their numbers
/// named.
#[endpoint(
    post,
    path = "/serials",
    permission = "inventory.write",
    request_body = RegisterSerialsRequest,
    responses(
        (status = 200, description = "Recorded.", body = Data<RegisteredResponse>),
        (status = 404, description = "No warehouse (`inventory.warehouse_not_found`), lot (`inventory.lot_not_found`) or goods of the variant there (`inventory.variant_not_found`).", body = Problem),
        (status = 409, description = "A number is already in stock (`inventory.serial_in_stock`), or there are fewer goods than numbers (`inventory.more_serials_than_goods`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn register_serials(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<RegisterSerialsRequest>,
) -> Result<Data<RegisteredResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let RegisterSerialsRequest { warehouse_id, variant_id, lot, serials } = input;
    let lot = lot.map(Into::into);
    let without_serial = service
        .register_serials(&tenant, &principal, warehouse_id, variant_id, lot, &serials)
        .await?;
    Ok(Data { data: RegisteredResponse { without_serial } })
}

/// Remove serial numbers that were recorded by mistake.
///
/// Requires `inventory.adjust` at the unit of the warehouse. The goods stay in stock, without a number. An AI agent's call waits for a person's approval.
#[endpoint(
    post,
    path = "/serials/remove",
    permission = "inventory.adjust", approval = "agent",
    request_body = RemoveSerialsRequest,
    responses(
        (status = 200, description = "Removed.", body = Data<RemovedResponse>),
        (status = 404, description = "No warehouse with this id; code `inventory.warehouse_not_found`.", body = Problem),
        (status = 409, description = "A number is not in this warehouse, or was picked for an order; code `inventory.serial_not_here`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn remove_serials(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<RemoveSerialsRequest>,
) -> Result<Data<RemovedResponse>, Error> {
    principal.may_attempt(&INVENTORY_ADJUST)?;
    let RemoveSerialsRequest { warehouse_id, variant_id, serials } = input;
    let removed =
        service.remove_serials(&tenant, &principal, warehouse_id, variant_id, &serials).await?;
    Ok(Data { data: RemovedResponse { removed } })
}

/// Pick the pieces that go with an order.
///
/// Requires `inventory.write` at the unit of the warehouse. For a hold of any module, orders included: the picked pieces leave with the next goods taken out for it, so pick
/// exactly those. Everything picked before in this warehouse is replaced.
#[endpoint(
    put,
    path = "/holds/{id}/serials",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the hold.")),
    request_body = PickSerialsRequest,
    responses(
        (status = 200, description = "Picked. The pieces: `GET /inventory/serials?hold_id=<id>`.", body = Data<PickedResponse>),
        (status = 404, description = "No hold with this id has goods in this warehouse; code `inventory.hold_not_found`.", body = Problem),
        (status = 409, description = "Nothing is held any more (`inventory.hold_closed`); a number is not in this warehouse or was picked for another order (`inventory.serial_not_here`); more are named than are held, or it is in another lot while the lots held still have enough, or in a lot that has none free, is promised to earlier orders or cannot be sold (`inventory.serial_in_other_lot`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn pick_serials(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<PickSerialsRequest>,
) -> Result<Data<PickedResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let PickSerialsRequest { warehouse_id, lines } = input;
    let pieces = pieces(lines);
    let picked = service.pick_serials(&tenant, &principal, id, warehouse_id, pieces).await?;
    Ok(Data { data: PickedResponse { picked } })
}
