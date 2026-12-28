//! Endpoint giữ hàng.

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
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::choice;
use super::serials::{PiecesRequest, pieces};
use crate::api::{Hold, Quantity};
use crate::entity::hold_status;
use crate::permissions::{INVENTORY_MANAGE, INVENTORY_READ, INVENTORY_WRITE};
use crate::service::InventoryService;
use crate::staff_holds::{HoldFilter, StaffChange, StaffHold, StaffReturn};

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![
        list_holds,
        create_hold,
        get_hold,
        keep_hold,
        release_hold,
        free_hold_key,
        commit_hold,
        commit_hold_part,
        change_hold,
        return_hold,
    ]
    .with_state(service)
}

/// How many of a variant.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct HoldLineRequest {
    /// A bundle is held as what it contains; a service or digital goods need no stock and are skipped.
    variant_id: Uuid,
    #[schema(minimum = 1, example = 2)]
    quantity: i64,
}

pub(crate) fn quantities(lines: Vec<HoldLineRequest>) -> Vec<Quantity> {
    let lines = lines.into_iter();
    lines.map(|line| Quantity { variant_id: line.variant_id, quantity: line.quantity }).collect()
}

/// Goods to hold for an order.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateHoldRequest {
    /// Your own key of the order, at most 96 letters, digits, `-`, `_`, `.` and `:`. The same key with the same lines answers the hold that is
    /// there and holds nothing more. Each selling unit has keys of its own.
    #[schema(example = "pos-0041")]
    key: String,
    /// The unit that sells; omitted: your only unit.
    org_id: Option<Uuid>,
    /// 1 to 200 lines: all are held, or none.
    #[schema(inline, min_items = 1, max_items = 200)]
    lines: Vec<HoldLineRequest>,
    /// When the goods are let go by themselves; omitted: never.
    until: Option<Timestamp>,
    /// Only from this warehouse.
    warehouse_id: Option<Uuid>,
    /// Whether the lines may come from several warehouses when no single one has them all. Default `true`.
    split: Option<bool>,
}

impl From<CreateHoldRequest> for StaffHold {
    fn from(input: CreateHoldRequest) -> Self {
        StaffHold {
            key: input.key,
            org_id: input.org_id,
            lines: quantities(input.lines),
            until: input.until,
            warehouse_id: input.warehouse_id,
            split: input.split.unwrap_or(true),
        }
    }
}

/// Goods of a hold that leave now.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommitPartRequest {
    /// Your own key of this part, at most 60 letters, digits, `-`, `_`, `.` and `:`: the same key with the same goods again takes out nothing more. Each hold
    /// has part keys of its own.
    #[schema(example = "pos-0041-part-1")]
    pub(crate) key: String,
    /// Variants as in the `lines` of the hold: what a bundle contains, not the bundle.
    #[schema(inline, min_items = 1, max_items = 200)]
    pub(crate) lines: Vec<HoldLineRequest>,
}

/// What to hold from now on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeHoldRequest {
    /// Everything the hold is for, also what already left: 1 to 200 lines.
    #[schema(inline, min_items = 1, max_items = 200)]
    lines: Vec<HoldLineRequest>,
    /// Goods that are added come only from this warehouse. Give the one the hold was made with.
    warehouse_id: Option<Uuid>,
    /// `false`: goods are added only from the warehouse that has all the rest of the hold, or nothing changes. Goods held already never move to another
    /// warehouse. Default `true`: goods that are added may come from several.
    split: Option<bool>,
}

impl ChangeHoldRequest {
    pub(crate) fn new(
        lines: Vec<HoldLineRequest>,
        warehouse_id: Option<Uuid>,
        split: Option<bool>,
    ) -> Self {
        ChangeHoldRequest { lines, warehouse_id, split }
    }
}

impl From<ChangeHoldRequest> for StaffChange {
    fn from(input: ChangeHoldRequest) -> Self {
        StaffChange {
            lines: quantities(input.lines),
            warehouse_id: input.warehouse_id,
            split: input.split.unwrap_or(true),
        }
    }
}

/// Until when to hold.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeepHoldRequest {
    /// A moment in the future; `null` or omitted: until the goods are let go or taken out.
    until: Option<Timestamp>,
}

/// Goods that came back and can be sold again.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReturnHoldRequest {
    /// Your own key of this return: the same key with the same goods again changes nothing. Each hold has return keys of its own.
    #[schema(example = "pos-0041-return-1")]
    key: String,
    /// Variants as in the `lines` of the hold: what a bundle contains, not the bundle.
    #[schema(inline, min_items = 1, max_items = 200)]
    lines: Vec<HoldLineRequest>,
    /// Where the goods are now; omitted: the warehouse they came from.
    warehouse_id: Option<Uuid>,
    /// Which pieces came back, of goods with serial numbers.
    #[schema(inline, max_items = 200)]
    serials: Option<Vec<PiecesRequest>>,
}

impl ReturnHoldRequest {
    pub(crate) fn new(
        key: String,
        lines: Vec<HoldLineRequest>,
        warehouse_id: Option<Uuid>,
        serials: Option<Vec<PiecesRequest>>,
    ) -> Self {
        ReturnHoldRequest { key, lines, warehouse_id, serials }
    }
}

impl From<ReturnHoldRequest> for StaffReturn {
    fn from(input: ReturnHoldRequest) -> Self {
        let ReturnHoldRequest { key, lines, warehouse_id, serials } = input;
        let serials = pieces(serials.unwrap_or_default());
        StaffReturn { key, lines: quantities(lines), warehouse_id, serials }
    }
}

/// A part of a hold, in one warehouse and lot.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct HoldLineResponse {
    variant_id: Uuid,
    warehouse_id: Uuid,
    /// Number of the lot; `null`: not tracked by lot, or sold before it arrived.
    lot: Option<String>,
    quantity: i64,
    /// How many of them came back after they went out.
    returned: i64,
    /// `held`, `committed`, `released` or `expired`. The lines differ when only a part left so far, or after a branch was split off into a tenant of
    /// its own and merged back.
    status: String,
}

/// Goods held for an order.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct HoldResponse {
    id: Uuid,
    /// Who holds: `api` when it was made here, else the module of this system, such as `orders`.
    #[schema(example = "api")]
    module: String,
    /// The key it gave.
    #[schema(example = "pos-0041")]
    key: String,
    /// The unit that sells.
    org_id: Uuid,
    /// `held` while any line is held, else `committed` when the goods of any line left, else `released` or `expired`.
    status: String,
    until: Option<Timestamp>,
    /// `true`: it is held or went out without all its goods. Some were let go after others left, or are in a warehouse of a branch that became a tenant of its own.
    incomplete: bool,
    lines: Vec<HoldLineResponse>,
}

impl From<Hold> for HoldResponse {
    fn from(hold: Hold) -> Self {
        let incomplete = hold.is_incomplete();
        let lines = hold.lines.into_iter().map(|line| HoldLineResponse {
            variant_id: line.variant_id,
            warehouse_id: line.warehouse_id,
            lot: line.lot,
            quantity: line.quantity,
            returned: line.returned,
            status: line.status.as_str().to_owned(),
        });
        HoldResponse {
            id: hold.id,
            module: hold.module,
            key: hold.key,
            org_id: hold.org_id,
            status: hold.status.as_str().to_owned(),
            until: hold.until,
            incomplete,
            lines: lines.collect(),
        }
    }
}

/// Which holds to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct HoldListQuery {
    /// `held`, `committed`, `released` or `expired`.
    status: Option<String>,
    /// Exactly this key, whoever holds.
    key: Option<String>,
}

pub(crate) fn hold_filter(
    status: Option<String>,
    key: Option<String>,
) -> Result<HoldFilter, Error> {
    Ok(HoldFilter { status: choice("status", status, &hold_status::ALL)?, key })
}

/// List goods held for orders.
///
/// Requires `inventory.read` at the unit that sells. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/holds",
    permission = "inventory.read",
    params(HoldListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of holds.", body = Page<HoldResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_holds(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<HoldListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<HoldResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let filter = hold_filter(filter.status, filter.key)?;
    let page = service.list_holds(&tenant, &principal, &filter, &request).await?;
    Ok(page.map(Into::into))
}

/// Hold goods for an order.
///
/// Requires `inventory.write` at the unit that sells. For a till or a shop system of your own: orders of this system hold their goods by
/// themselves. One warehouse is preferred when it has everything, by `priority`; the lot that expires first goes first.
#[endpoint(
    post,
    path = "/holds",
    permission = "inventory.write",
    request_body = CreateHoldRequest,
    responses(
        (status = 201, description = "Held, now or by an earlier call with the same key: look at `status`.", body = Data<HoldResponse>),
        (status = 404, description = "No variant (`inventory.variant_not_found`), or no warehouse that serves the unit (`inventory.warehouse_not_found`), like that.", body = Problem),
        (status = 409, description = "Not enough stock: nothing is held, `errors` has an entry for each variant that is short (`inventory.not_enough_stock`). The key holds other goods (`inventory.hold_key_reused`), or held these and was let go or ran out, wholly (`inventory.hold_closed`) or in part (`inventory.hold_incomplete`). A bundle contains nothing (`inventory.bundle_empty`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_hold(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateHoldRequest>,
) -> Result<Created<HoldResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let hold = service.create_staff_hold(&tenant, &principal, input.into()).await?;
    Ok(Created::new(format!("/inventory/holds/{}", hold.id), hold.into()))
}

/// Get a hold.
///
/// Requires `inventory.read` at the unit that sells.
#[endpoint(
    get,
    path = "/holds/{id}",
    permission = "inventory.read",
    params(("id" = Uuid, Path, description = "Id of the hold.")),
    responses(
        (status = 200, description = "The hold.", body = Data<HoldResponse>),
        (status = 404, description = "No hold with this id; code `inventory.hold_not_found`.", body = Problem),
    )
)]
async fn get_hold(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<HoldResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    Ok(Data { data: service.get_hold(&tenant, &principal, id).await?.into() })
}

/// Change until when goods are held.
///
/// Requires `inventory.write` at the unit that sells. Only holds made here, not those of an order of this system.
#[endpoint(
    post,
    path = "/holds/{id}/keep",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the hold.")),
    request_body = KeepHoldRequest,
    responses(
        (status = 200, description = "The hold.", body = Data<HoldResponse>),
        (status = 404, description = "No hold with this id; code `inventory.hold_not_found`.", body = Problem),
        (status = 409, description = "The hold is over (`inventory.hold_closed`), a part of it was let go (`inventory.hold_incomplete`), or it belongs to an order of this system (`inventory.hold_owned`).", body = Problem),
        (status = 422, description = "The moment is not in the future; see `errors`.", body = Problem),
    )
)]
async fn keep_hold(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<KeepHoldRequest>,
) -> Result<Data<HoldResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let hold = service.keep_staff_hold(&tenant, &principal, id, input.until).await?;
    Ok(Data { data: hold.into() })
}

/// Let held goods go.
///
/// Requires `inventory.write` at the unit that sells. Again: nothing more happens. A hold left behind when a branch became a tenant of its own (the unit
/// that sells is not here any more) is let go by who has `inventory.write` at all its warehouses, whoever made it.
#[endpoint(
    post,
    path = "/holds/{id}/release",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the hold.")),
    responses(
        (status = 200, description = "The hold.", body = Data<HoldResponse>),
        (status = 404, description = "No hold with this id; code `inventory.hold_not_found`.", body = Problem),
        (status = 409, description = "The goods already left (`inventory.hold_committed`), or the hold belongs to an order of this system (`inventory.hold_owned`).", body = Problem),
    )
)]
async fn release_hold(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<HoldResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    Ok(Data { data: service.release_staff_hold(&tenant, &principal, id).await?.into() })
}

/// Free the key of a hold left behind.
///
/// Requires `inventory.read`, and `inventory.manage` at all warehouses of the hold (at the root unit when it has no lines). Only when a branch became a tenant of its own and the
/// unit that sells is not here any more: the order may have held its goods again under the same key there, and two holds with one key stop the two
/// tenants from being merged. The hold keeps its lines and gets a key nobody can use, so its order no longer finds it, not even after the merge: do it only when a
/// merge was refused because of the key. Goods that an `incomplete` hold still has at the other tenant come back with the merge; from then on they are let
/// go or taken out here, by staff. Again: nothing more happens. An AI agent's call waits for a person's approval.
#[endpoint(
    post,
    path = "/holds/{id}/free-key",
    permission = "inventory.manage", approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the hold.")),
    responses(
        (status = 200, description = "The hold, with its new key.", body = Data<HoldResponse>),
        (status = 404, description = "No hold with this id; code `inventory.hold_not_found`.", body = Problem),
        (status = 409, description = "The unit that sells is still here, or goods are still held; code `inventory.hold_key_in_use`.", body = Problem),
    )
)]
async fn free_hold_key(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<HoldResponse>, Error> {
    principal.may_attempt(&INVENTORY_MANAGE)?;
    Ok(Data { data: service.free_left_key(&tenant, &principal, id).await?.into() })
}

/// Take held goods out of the warehouse.
///
/// Requires `inventory.write` at the unit that sells. When the goods are handed over. Again: nothing more happens.
#[endpoint(
    post,
    path = "/holds/{id}/commit",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the hold.")),
    responses(
        (status = 200, description = "The hold, with the lots that really went out.", body = Data<HoldResponse>),
        (status = 404, description = "No hold with this id; code `inventory.hold_not_found`.", body = Problem),
        (status = 409, description = "The hold was let go, wholly (`inventory.hold_closed`) or in part (`inventory.hold_incomplete`), the goods are not in the warehouse yet or any more (`inventory.goods_not_here`), the pieces that leave must be picked first (`inventory.serials_required`), or the hold belongs to an order of this system (`inventory.hold_owned`).", body = Problem),
    )
)]
async fn commit_hold(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<HoldResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    Ok(Data { data: service.commit_staff_hold(&tenant, &principal, id).await?.into() })
}

/// Take a part of the held goods out of the warehouse.
///
/// Requires `inventory.write` at the unit that sells. For an order handed over in several parts: the rest stays held. The last part, or `commit`, takes out what
/// is left; `release` lets it go.
#[endpoint(
    post,
    path = "/holds/{id}/commit-part",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the hold.")),
    request_body = CommitPartRequest,
    responses(
        (status = 200, description = "The hold: the lines that left are `committed`, the others `held`.", body = Data<HoldResponse>),
        (status = 404, description = "No hold with this id; code `inventory.hold_not_found`.", body = Problem),
        (status = 409, description = "More leaves than is still held (`inventory.part_too_large`), the key was used for another part (`inventory.part_key_reused`), nothing is held any more (`inventory.hold_closed`), a part was let go (`inventory.hold_incomplete`), the goods are not in the warehouse yet or any more (`inventory.goods_not_here`), the pieces that leave must be picked first (`inventory.serials_required`), or the hold belongs to an order of this system (`inventory.hold_owned`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn commit_hold_part(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CommitPartRequest>,
) -> Result<Data<HoldResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let lines = quantities(input.lines);
    let hold = service.commit_staff_part(&tenant, &principal, id, &input.key, &lines).await?;
    Ok(Data { data: hold.into() })
}

/// Change what is held.
///
/// Requires `inventory.write` at the unit that sells. What you send replaces everything the hold is for: what is added is held, what is taken away is let go,
/// all of it or nothing. Again with the same lines: nothing more happens.
#[endpoint(
    put,
    path = "/holds/{id}/lines",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the hold.")),
    request_body = ChangeHoldRequest,
    responses(
        (status = 200, description = "The hold.", body = Data<HoldResponse>),
        (status = 404, description = "No hold (`inventory.hold_not_found`), variant (`inventory.variant_not_found`) or warehouse that serves the unit (`inventory.warehouse_not_found`) like that.", body = Problem),
        (status = 409, description = "Not enough stock: nothing changed, `errors` has an entry for each variant that is short (`inventory.not_enough_stock`). More of a variant already left than you ask for (`inventory.part_already_left`), nothing is held any more (`inventory.hold_closed`), a part was let go or is at another tenant (`inventory.hold_incomplete`), a bundle contains nothing (`inventory.bundle_empty`), or the hold belongs to an order of this system (`inventory.hold_owned`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn change_hold(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ChangeHoldRequest>,
) -> Result<Data<HoldResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let hold = service.change_staff_hold(&tenant, &principal, id, input.into()).await?;
    Ok(Data { data: hold.into() })
}

/// Take back goods that went out.
///
/// Requires `inventory.write` at the unit that sells, and at the warehouse named. Only goods that can be sold again: they return to the lots
/// they came from.
#[endpoint(
    post,
    path = "/holds/{id}/returns",
    permission = "inventory.write",
    params(("id" = Uuid, Path, description = "Id of the hold.")),
    request_body = ReturnHoldRequest,
    responses(
        (status = 200, description = "The hold, with how many came back.", body = Data<HoldResponse>),
        (status = 404, description = "No hold (`inventory.hold_not_found`) or warehouse (`inventory.warehouse_not_found`) with this id.", body = Problem),
        (status = 409, description = "The goods never left (`inventory.hold_not_committed`), more comes back than went out (`inventory.returned_too_much`), the key was used for another return (`inventory.return_key_reused`), a piece did not leave with this hold (`inventory.serial_did_not_leave`), or the hold belongs to an order of this system (`inventory.hold_owned`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn return_hold(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ReturnHoldRequest>,
) -> Result<Data<HoldResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let hold = service.return_staff_hold(&tenant, &principal, id, input.into()).await?;
    Ok(Data { data: hold.into() })
}
