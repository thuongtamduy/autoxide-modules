//! Endpoint của kho.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version;
use crate::entity::{Warehouse, serves};
use crate::permissions::{INVENTORY_MANAGE, INVENTORY_READ, INVENTORY_WRITE};
use crate::service::InventoryService;
use crate::warehouses::WarehouseInput;

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![
        list_warehouses,
        create_warehouse,
        get_warehouse,
        update_warehouse,
        delete_warehouse,
        list_transfer_destinations,
        replay_stock,
    ]
    .with_state(service)
}

/// A replay that was asked for.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ReplayResponse {
    /// `true`: it runs in the background within moments.
    pub(crate) queued: bool,
}

/// A place where goods are kept: the back room of a shop, a central warehouse.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct WarehouseResponse {
    id: Uuid,
    /// Unit of the organization tree it belongs to. It never changes.
    org_id: Uuid,
    #[schema(example = "KHO-Q1")]
    code: String,
    #[schema(example = "Kho cửa hàng Quận 1")]
    name: String,
    address: Option<String>,
    /// `false`: nothing is sold from it. Goods can still come in, be moved away, and leave for orders that already hold them.
    active: bool,
    /// Orders take goods from the warehouse with the lowest number first.
    priority: i32,
    /// Which units may sell from it: `own_unit`, `units_below` (its unit and those under it) or `everyone`.
    serves: String,
    /// Whether goods may be sold before they arrive, unless a variant says otherwise.
    allow_backorder: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the warehouse: the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Warehouse> for WarehouseResponse {
    fn from(row: Warehouse) -> Self {
        WarehouseResponse {
            version: version(row.updated_at),
            id: row.id,
            org_id: row.org_id,
            code: row.code,
            name: row.name,
            address: row.address,
            active: row.active,
            priority: row.priority,
            serves: row.serves,
            allow_backorder: row.allow_backorder,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// A new warehouse.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateWarehouseRequest {
    /// Unit of the organization tree it belongs to; omitted: your only unit. It cannot be changed later.
    org_id: Option<Uuid>,
    /// Short code, one per tenant: letters without accents, digits, `-` and `_`, at most 32; stored in upper case. Files name the warehouse by it.
    #[schema(example = "KHO-Q1")]
    code: String,
    /// At most 200 characters.
    #[schema(example = "Kho cửa hàng Quận 1")]
    name: String,
    /// At most 500 characters.
    address: Option<String>,
    /// Default `true`.
    active: Option<bool>,
    /// 0 to 10000; orders take goods from the lowest number first. Default 100.
    #[schema(minimum = 0, maximum = 10000)]
    priority: Option<i32>,
    /// Which units may sell from it: `own_unit`, `units_below` (the default: its unit and those under it) or `everyone`.
    serves: Option<String>,
    /// Whether goods may be sold before they arrive. Default `false`.
    allow_backorder: Option<bool>,
}

impl CreateWarehouseRequest {
    pub(crate) fn split(self) -> (Option<Uuid>, WarehouseInput) {
        let input = WarehouseInput {
            code: self.code,
            name: self.name,
            address: self.address,
            active: self.active.unwrap_or(true),
            priority: self.priority.unwrap_or(100),
            serves: self.serves.unwrap_or_else(|| serves::UNITS_BELOW.to_owned()),
            allow_backorder: self.allow_backorder.unwrap_or(false),
        };
        (self.org_id, input)
    }
}

/// Everything that can change in a warehouse: it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateWarehouseRequest {
    /// Short code, one per tenant.
    code: String,
    name: String,
    /// Omitted or `null`: none.
    address: Option<String>,
    active: bool,
    #[schema(minimum = 0, maximum = 10000)]
    priority: i32,
    /// `own_unit`, `units_below` or `everyone`.
    serves: String,
    allow_backorder: bool,
}

impl From<UpdateWarehouseRequest> for WarehouseInput {
    fn from(input: UpdateWarehouseRequest) -> Self {
        let UpdateWarehouseRequest {
            code,
            name,
            address,
            active,
            priority,
            serves,
            allow_backorder,
        } = input;
        WarehouseInput { code, name, address, active, priority, serves, allow_backorder }
    }
}

/// Which warehouses to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct WarehouseListQuery {
    /// `true`: only those goods are sold from; `false`: only those turned off.
    active: Option<bool>,
}

/// Where the goods leave.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct DestinationQuery {
    /// Id of the warehouse the goods leave.
    from_warehouse_id: Uuid,
}

/// List warehouses.
///
/// Requires `inventory.read`. In the order orders take goods from them: lowest `priority` first.
#[endpoint(
    get,
    path = "/warehouses",
    permission = "inventory.read",
    params(WarehouseListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of warehouses.", body = Page<WarehouseResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_warehouses(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<WarehouseListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<WarehouseResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list_warehouses(&tenant, &principal, filter.active, &request).await?;
    Ok(page.map(Into::into))
}

/// List the warehouses goods can be sent to.
///
/// Requires `inventory.write` at the warehouse the goods leave. Those you may see, and those of the units above it (a shop sends goods back to
/// the central warehouse without seeing its stock).
#[endpoint(
    get,
    path = "/transfer-destinations",
    permission = "inventory.write",
    params(DestinationQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of warehouses.", body = Page<WarehouseResponse>),
        (status = 404, description = "No warehouse with this id; code `inventory.warehouse_not_found`.", body = Problem),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_transfer_destinations(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<DestinationQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<WarehouseResponse>, Error> {
    principal.may_attempt(&INVENTORY_WRITE)?;
    let request = PageRequest::try_from(page)?;
    let from = filter.from_warehouse_id;
    let page = service.list_transfer_destinations(&tenant, &principal, from, &request).await?;
    Ok(page.map(Into::into))
}

/// Add a warehouse.
///
/// Requires `inventory.manage` at its unit. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/warehouses",
    permission = "inventory.manage",
    request_body = CreateWarehouseRequest,
    responses(
        (status = 201, description = "Created.", body = Data<WarehouseResponse>),
        (status = 409, description = "Another warehouse has the code (`inventory.warehouse_code_taken`), or there are too many (`inventory.warehouses_full`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_warehouse(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateWarehouseRequest>,
) -> Result<Created<WarehouseResponse>, Error> {
    principal.may_attempt(&INVENTORY_MANAGE)?;
    let (org_id, input) = input.split();
    let row = service.create_warehouse(&tenant, &principal, org_id, input).await?;
    Ok(Created::new(format!("/inventory/warehouses/{}", row.id), row.into()))
}

/// Get a warehouse.
///
/// Requires `inventory.read` at its unit.
#[endpoint(
    get,
    path = "/warehouses/{id}",
    permission = "inventory.read",
    params(("id" = Uuid, Path, description = "Id of the warehouse.")),
    responses(
        (status = 200, description = "The warehouse.", body = Data<WarehouseResponse>, etag),
        (status = 404, description = "No warehouse with this id; code `inventory.warehouse_not_found`.", body = Problem),
    )
)]
async fn get_warehouse(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<WarehouseResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let row = service.house_to_read(&tenant, &principal, id).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Change a warehouse.
///
/// Requires `inventory.manage` at its unit and the `If-Match` header. Turning it off stops sales from it at once; goods already held for orders
/// stay held.
#[endpoint(
    put,
    path = "/warehouses/{id}",
    permission = "inventory.manage",
    params(("id" = Uuid, Path, description = "Id of the warehouse."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateWarehouseRequest,
    responses(
        (status = 200, description = "The warehouse after the change.", body = Data<WarehouseResponse>, etag),
        (status = 404, description = "No warehouse with this id; code `inventory.warehouse_not_found`.", body = Problem),
        (status = 409, description = "Another warehouse has the code; code `inventory.warehouse_code_taken`.", body = Problem),
        (status = 412, description = "The warehouse changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_warehouse(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateWarehouseRequest>,
) -> Result<Tagged<WarehouseResponse>, Error> {
    principal.may_attempt(&INVENTORY_MANAGE)?;
    let expected = if_match.required()?;
    let row = service.update_warehouse(&tenant, &principal, id, input.into(), expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Delete a warehouse that was never used.
///
/// Requires `inventory.manage` at its unit and the `If-Match` header. One with a stock ledger can only be turned off: the ledger stays.
#[endpoint(
    delete,
    path = "/warehouses/{id}",
    permission = "inventory.manage",
    params(("id" = Uuid, Path, description = "Id of the warehouse."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No warehouse with this id; code `inventory.warehouse_not_found`.", body = Problem),
        (status = 409, description = "It has a stock ledger, goods on their way to it or an open count; code `inventory.warehouse_in_use`.", body = Problem),
        (status = 412, description = "The warehouse changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_warehouse(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&INVENTORY_MANAGE)?;
    let expected = if_match.required()?;
    service.delete_warehouse(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// Tell again which warehouses there are and what they have.
///
/// Requires `inventory.manage` for the whole tenant. For whoever runs the server, when a list filtered by stock (`GET /catalog/products?stock=…`)
/// does not agree with the warehouses: modules that keep their own copy get every warehouse and stock again (`inventory.state_restated`).
/// It changes no stock, notifies nobody, and may be sent again. After an upgrade it runs once by itself.
#[endpoint(
    post,
    path = "/replay",
    permission = "inventory.manage",
    responses(
        (status = 200, description = "It will run.", body = Data<ReplayResponse>),
        (status = 403, description = "You may manage warehouses only in a part of the tenant; code `org_out_of_scope`.", body = Problem),
    )
)]
async fn replay_stock(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<ReplayResponse>, Error> {
    principal.may_attempt(&INVENTORY_MANAGE)?;
    service.replay_stock(&tenant, &principal).await?;
    Ok(Data { data: ReplayResponse { queued: true } })
}
