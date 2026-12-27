//! Endpoint nhà cung cấp.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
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
use crate::entity::Supplier;
use crate::permissions::{INVENTORY_PURCHASE, INVENTORY_READ};
use crate::service::InventoryService;
use crate::suppliers::SupplierInput;

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![list_suppliers, create_supplier, get_supplier, update_supplier].with_state(service)
}

/// A supplier to add.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateSupplierRequest {
    /// The unit it belongs to; warehouses of this unit and those below it may order from it. Omitted: your own unit.
    org_id: Option<Uuid>,
    /// 1 to 32 letters without accents, digits, `-` or `_`; upper and lower case are the same.
    #[schema(example = "NCC-01")]
    code: String,
    /// At most 200 characters.
    #[schema(example = "Công ty Bao bì Xanh")]
    name: String,
    /// Tax code of the company, at most 20 letters, digits or `-`.
    tax_code: Option<String>,
    /// How many days its goods usually take.
    #[schema(minimum = 0, maximum = 365)]
    lead_days: Option<i32>,
    /// At most 500 characters. Do not write names, phone numbers or addresses of people here.
    note: Option<String>,
}

impl CreateSupplierRequest {
    pub(crate) fn split(self) -> (Option<Uuid>, SupplierInput) {
        let CreateSupplierRequest { org_id, code, name, tax_code, lead_days, note } = self;
        (org_id, SupplierInput { code, name, tax_code, lead_days, note, active: true })
    }
}

/// Everything that can change in a supplier: it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateSupplierRequest {
    code: String,
    name: String,
    tax_code: Option<String>,
    #[schema(minimum = 0, maximum = 365)]
    lead_days: Option<i32>,
    /// At most 500 characters. Do not write names, phone numbers or addresses of people here.
    note: Option<String>,
    /// `false`: nothing new is ordered from it.
    active: bool,
}

impl From<UpdateSupplierRequest> for SupplierInput {
    fn from(input: UpdateSupplierRequest) -> Self {
        let UpdateSupplierRequest { code, name, tax_code, lead_days, note, active } = input;
        SupplierInput { code, name, tax_code, lead_days, note, active }
    }
}

/// Who the shop buys from.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SupplierResponse {
    id: Uuid,
    org_id: Uuid,
    code: String,
    name: String,
    tax_code: Option<String>,
    lead_days: Option<i32>,
    note: Option<String>,
    active: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the supplier: the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Supplier> for SupplierResponse {
    fn from(row: Supplier) -> Self {
        SupplierResponse {
            version: version(row.updated_at),
            id: row.id,
            org_id: row.org_id,
            code: row.code,
            name: row.name,
            tax_code: row.tax_code,
            lead_days: row.lead_days,
            note: row.note,
            active: row.active,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// Which suppliers to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct SupplierListQuery {
    /// `true`: only those orders may go to; `false`: only those turned off.
    active: Option<bool>,
    /// Those this warehouse may order from, also the ones of units above yours (needs `inventory.purchase` at the warehouse).
    warehouse_id: Option<Uuid>,
}

/// List suppliers.
///
/// Requires `inventory.read`. By code.
#[endpoint(
    get,
    path = "/suppliers",
    permission = "inventory.read",
    params(SupplierListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of suppliers.", body = Page<SupplierResponse>),
        (status = 404, description = "No warehouse with this id; code `inventory.warehouse_not_found`.", body = Problem),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_suppliers(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<SupplierListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<SupplierResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let request = PageRequest::try_from(page)?;
    let SupplierListQuery { active, warehouse_id } = filter;
    let page = service.list_suppliers(&tenant, &principal, active, warehouse_id, &request).await?;
    Ok(page.map(Into::into))
}

/// Add a supplier.
///
/// Requires `inventory.purchase` at its unit.
#[endpoint(
    post,
    path = "/suppliers",
    permission = "inventory.purchase",
    request_body = CreateSupplierRequest,
    responses(
        (status = 201, description = "Added.", body = Data<SupplierResponse>),
        (status = 409, description = "The code belongs to another supplier; code `inventory.supplier_code_taken`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_supplier(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateSupplierRequest>,
) -> Result<Created<SupplierResponse>, Error> {
    principal.may_attempt(&INVENTORY_PURCHASE)?;
    let (org_id, input) = input.split();
    let row = service.create_supplier(&tenant, &principal, org_id, input).await?;
    Ok(Created::new(format!("/inventory/suppliers/{}", row.id), row.into()))
}

/// Get a supplier.
///
/// Requires `inventory.read` at its unit.
#[endpoint(
    get,
    path = "/suppliers/{id}",
    permission = "inventory.read",
    params(("id" = Uuid, Path, description = "Id of the supplier.")),
    responses(
        (status = 200, description = "The supplier.", body = Data<SupplierResponse>, etag),
        (status = 404, description = "No supplier with this id; code `inventory.supplier_not_found`.", body = Problem),
    )
)]
async fn get_supplier(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<SupplierResponse>, Error> {
    principal.may_attempt(&INVENTORY_READ)?;
    let row = service.get_supplier(&tenant, &principal, id).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Change a supplier.
///
/// Requires `inventory.purchase` at its unit and the `If-Match` header. What you send replaces everything.
#[endpoint(
    put,
    path = "/suppliers/{id}",
    permission = "inventory.purchase",
    params(("id" = Uuid, Path, description = "Id of the supplier."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    request_body = UpdateSupplierRequest,
    responses(
        (status = 200, description = "The supplier.", body = Data<SupplierResponse>, etag),
        (status = 404, description = "No supplier with this id; code `inventory.supplier_not_found`.", body = Problem),
        (status = 409, description = "The code belongs to another supplier; code `inventory.supplier_code_taken`.", body = Problem),
        (status = 412, description = "The supplier changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_supplier(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateSupplierRequest>,
) -> Result<Tagged<SupplierResponse>, Error> {
    principal.may_attempt(&INVENTORY_PURCHASE)?;
    let expected = if_match.required()?;
    let row = service.update_supplier(&tenant, &principal, id, input.into(), expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}
