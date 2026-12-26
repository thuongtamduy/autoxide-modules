//! Nhãn khách.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::groups::{CustomerMembersRequest, CustomerMembersResponse};
use super::version_string;
use crate::entity::Label;
use crate::permissions::{CUSTOMERS_READ, GROUPS_MANAGE};
use crate::service::CustomerService;

pub(crate) fn routes(service: Arc<CustomerService>) -> Routes {
    routes![list_labels, create_label, get_label, update_label, delete_label, change_label_members]
        .with_state(service)
}

/// A label staff put on customers.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CustomerLabelResponse {
    id: Uuid,
    /// The organization unit it belongs to: customers of that unit and of the units below can have it.
    org_id: Uuid,
    #[schema(example = "VIP")]
    name: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the label: the `ETag` of the REST responses, and the `version` MCP tools take.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Label> for CustomerLabelResponse {
    fn from(row: Label) -> Self {
        CustomerLabelResponse {
            id: row.id,
            org_id: row.org_id,
            name: row.name,
            created_at: row.created_at,
            updated_at: row.updated_at,
            version: version_string(row.updated_at),
        }
    }
}

fn tagged(row: Label) -> Tagged<CustomerLabelResponse> {
    Tagged { version: row.updated_at, data: row.into() }
}

/// A new label.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCustomerLabelRequest {
    /// 1 to 50 characters, unique in the unit whatever the case.
    #[schema(example = "VIP")]
    pub name: String,
    /// The organization unit it belongs to. Omit when you work in one unit only; otherwise `org_required`.
    pub org_id: Option<Uuid>,
}

/// The new name of a label.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCustomerLabelRequest {
    /// 1 to 50 characters.
    name: String,
}

/// List customer labels.
///
/// Requires `customers.read`; its scope decides which labels you see. Sorted A to Z.
#[endpoint(
    get,
    path = "/labels",
    permission = "customers.read",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of labels.", body = Page<CustomerLabelResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_labels(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<NaturalOrderPageQuery>,
) -> Result<Page<CustomerLabelResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let page = PageRequest::try_from(query)?;
    Ok(service.list_labels(&tenant, &principal, &page).await?.map(CustomerLabelResponse::from))
}

/// Create a customer label.
///
/// Requires `customers.groups.manage` covering the unit.
#[endpoint(
    post,
    path = "/labels",
    permission = "customers.groups.manage",
    request_body = CreateCustomerLabelRequest,
    responses(
        (status = 201, description = "Created.", body = Data<CustomerLabelResponse>),
        (status = 403, description = "Missing permission `customers.groups.manage` (`permission_denied`), `org_id` is outside your scope (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 409, description = "The unit already has a label with this name; code `customers.label_name_taken`.", body = Problem),
        (status = 422, description = "A value is invalid (see `errors`), or you work in several units and gave no `org_id` (`org_required`).", body = Problem),
    )
)]
async fn create_label(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateCustomerLabelRequest>,
) -> Result<Created<CustomerLabelResponse>, Error> {
    principal.may_attempt(&GROUPS_MANAGE)?;
    let label = service.create_label(&tenant, &principal, input.org_id, &input.name).await?;
    Ok(Created::new(format!("/customers/labels/{}", label.id), label.into()))
}

/// Get a customer label.
///
/// Requires `customers.read` covering the label.
#[endpoint(
    get,
    path = "/labels/{id}",
    permission = "customers.read",
    params(("id" = Uuid, Path, description = "Id of the label.")),
    responses(
        (status = 200, description = "The label.", body = Data<CustomerLabelResponse>, etag),
        (status = 404, description = "No label with this id in your scope; code `customers.label_not_found`.", body = Problem),
    )
)]
async fn get_label(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CustomerLabelResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    Ok(tagged(service.get_label(&tenant, &principal, id).await?))
}

/// Rename a customer label.
///
/// Requires `customers.groups.manage` covering the label.
#[endpoint(
    patch,
    path = "/labels/{id}",
    permission = "customers.groups.manage",
    params(("id" = Uuid, Path, description = "Id of the label."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the label since; otherwise `412`.")),
    request_body = UpdateCustomerLabelRequest,
    responses(
        (status = 200, description = "The label after the change.", body = Data<CustomerLabelResponse>, etag),
        (status = 403, description = "Missing permission `customers.groups.manage` (`permission_denied`), it does not cover this label (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No label with this id in your scope; code `customers.label_not_found`.", body = Problem),
        (status = 409, description = "The unit already has a label with this name; code `customers.label_name_taken`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the label changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn update_label(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateCustomerLabelRequest>,
) -> Result<Tagged<CustomerLabelResponse>, Error> {
    principal.may_attempt(&GROUPS_MANAGE)?;
    let expected = if_match.expected()?;
    Ok(tagged(service.rename_label(&tenant, &principal, id, &input.name, expected).await?))
}

/// Delete a customer label.
///
/// Requires `customers.groups.manage` covering the label. It comes off every customer.
#[endpoint(
    delete,
    path = "/labels/{id}",
    permission = "customers.groups.manage",
    params(("id" = Uuid, Path, description = "Id of the label."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the label is deleted only if nobody changed it since; otherwise `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Missing permission `customers.groups.manage` (`permission_denied`), it does not cover this label (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No label with this id in your scope; code `customers.label_not_found`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the label changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_label(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&GROUPS_MANAGE)?;
    service.delete_label(&tenant, &principal, id, if_match.expected()?).await?;
    Ok(NoContent)
}

/// Put a label on customers, or take it off.
///
/// Requires `customers.groups.manage` covering the label and every customer. When one id is wrong nothing changes, and `errors` names
/// its place.
#[endpoint(
    post,
    path = "/labels/{id}/members",
    permission = "customers.groups.manage",
    params(("id" = Uuid, Path, description = "Id of the label.")),
    request_body = CustomerMembersRequest,
    responses(
        (status = 200, description = "How many customers got the label and lost it.", body = Data<CustomerMembersResponse>),
        (status = 403, description = "Missing permission `customers.groups.manage` (`permission_denied`), it does not cover the label or a customer (`org_out_of_scope`), or a unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No label with this id in your scope; code `customers.label_not_found`.", body = Problem),
        (status = 409, description = "A customer already has 50 labels; code `customers.too_many_labels`.", body = Problem),
        (status = 422, description = "An id is not a customer you can see, or a list is too long; see `errors`.", body = Problem),
    )
)]
async fn change_label_members(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CustomerMembersRequest>,
) -> Result<Data<CustomerMembersResponse>, Error> {
    principal.may_attempt(&GROUPS_MANAGE)?;
    let done = service.change_label_members(&tenant, &principal, id, &input.into()).await?;
    Ok(Data { data: done.into() })
}
