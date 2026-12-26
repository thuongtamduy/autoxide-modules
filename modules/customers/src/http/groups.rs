//! Nhóm khách, và lệnh đưa khách vào / ra (kiểu vào / ra của lệnh đó dùng chung với nhãn).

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

use super::version_string;
use crate::entity::Group;
use crate::groups::{GroupChanges, MemberOutcome};
use crate::members::MemberChanges;
use crate::permissions::{CUSTOMERS_READ, GROUPS_MANAGE};
use crate::service::CustomerService;

pub(crate) fn routes(service: Arc<CustomerService>) -> Routes {
    routes![list_groups, create_group, get_group, update_group, delete_group, change_group_members]
        .with_state(service)
}

/// A customer group.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CustomerGroupResponse {
    id: Uuid,
    /// The organization unit it belongs to: customers of that unit and of the units below can be in it.
    org_id: Uuid,
    #[schema(example = "Wholesale")]
    name: String,
    description: String,
    /// The price list of `catalog` its members buy from; `null`: the prices for everyone.
    price_list_id: Option<Uuid>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the group: the `ETag` of the REST responses, and the `version` MCP tools take.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Group> for CustomerGroupResponse {
    fn from(row: Group) -> Self {
        CustomerGroupResponse {
            id: row.id,
            org_id: row.org_id,
            name: row.name,
            description: row.description,
            price_list_id: row.price_list_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
            version: version_string(row.updated_at),
        }
    }
}

fn tagged(row: Group) -> Tagged<CustomerGroupResponse> {
    Tagged { version: row.updated_at, data: row.into() }
}

/// A new customer group.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCustomerGroupRequest {
    /// 1 to 100 characters, unique in the unit whatever the case.
    #[schema(example = "Wholesale")]
    pub name: String,
    /// At most 1000 characters, for staff.
    pub description: Option<String>,
    /// Id of a price list of `catalog` (`GET /api/v1/catalog/price-lists`). It is not checked here: a list that is off or gone gives the
    /// price for everyone.
    pub price_list_id: Option<Uuid>,
    /// The organization unit it belongs to. Omit when you work in one unit only; otherwise `org_required`.
    pub org_id: Option<Uuid>,
}

impl CreateCustomerGroupRequest {
    pub(crate) fn split(self) -> (Option<Uuid>, GroupChanges) {
        let changes = GroupChanges {
            name: Some(self.name),
            description: self.description,
            price_list_id: Some(self.price_list_id),
        };
        (self.org_id, changes)
    }
}

/// Changes to a customer group. Omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCustomerGroupRequest {
    /// 1 to 100 characters.
    pub name: Option<String>,
    /// At most 1000 characters.
    pub description: Option<String>,
    /// Another price list. The change applies to every member at their next purchase.
    pub price_list_id: Option<Uuid>,
    /// `true`: the members pay the prices for everyone again. Not together with `price_list_id`.
    #[serde(default)]
    pub remove_price_list: bool,
}

impl UpdateCustomerGroupRequest {
    pub(crate) fn changes(self) -> Result<GroupChanges, Error> {
        if self.remove_price_list && self.price_list_id.is_some() {
            return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
                "remove_price_list",
                "exclusive",
                "cannot be given together with `price_list_id`",
            )]));
        }
        let price_list_id =
            if self.remove_price_list { Some(None) } else { self.price_list_id.map(Some) };
        Ok(GroupChanges { name: self.name, description: self.description, price_list_id })
    }
}

/// Which customers to put in and take out.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CustomerMembersRequest {
    /// Ids of customers to put in, at most 500.
    #[serde(default)]
    pub add: Vec<Uuid>,
    /// Ids of customers to take out, at most 500.
    #[serde(default)]
    pub remove: Vec<Uuid>,
}

impl From<CustomerMembersRequest> for MemberChanges {
    fn from(input: CustomerMembersRequest) -> Self {
        MemberChanges { add: input.add, remove: input.remove }
    }
}

/// What changed.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CustomerMembersResponse {
    /// Customers put in now; those already in are not counted.
    added: usize,
    /// Customers taken out now; those already out are not counted.
    removed: usize,
}

impl From<MemberOutcome> for CustomerMembersResponse {
    fn from(outcome: MemberOutcome) -> Self {
        CustomerMembersResponse { added: outcome.added, removed: outcome.removed }
    }
}

/// List customer groups.
///
/// Requires `customers.read`; its scope decides which groups you see. Sorted A to Z.
#[endpoint(
    get,
    path = "/groups",
    permission = "customers.read",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of groups.", body = Page<CustomerGroupResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_groups(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<NaturalOrderPageQuery>,
) -> Result<Page<CustomerGroupResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let page = PageRequest::try_from(query)?;
    Ok(service.list_groups(&tenant, &principal, &page).await?.map(CustomerGroupResponse::from))
}

/// Create a customer group.
///
/// Requires `customers.groups.manage` covering the unit. A customer is in at most one group, which decides the price list they buy
/// from; use labels for everything else.
#[endpoint(
    post,
    path = "/groups",
    permission = "customers.groups.manage",
    request_body = CreateCustomerGroupRequest,
    responses(
        (status = 201, description = "Created.", body = Data<CustomerGroupResponse>),
        (status = 403, description = "Missing permission `customers.groups.manage` (`permission_denied`), `org_id` is outside your scope (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 409, description = "The unit already has a group with this name; code `customers.group_name_taken`.", body = Problem),
        (status = 422, description = "A value is invalid (see `errors`), or you work in several units and gave no `org_id` (`org_required`).", body = Problem),
    )
)]
async fn create_group(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateCustomerGroupRequest>,
) -> Result<Created<CustomerGroupResponse>, Error> {
    principal.may_attempt(&GROUPS_MANAGE)?;
    let (org, changes) = input.split();
    let group = service.create_group(&tenant, &principal, org, changes).await?;
    Ok(Created::new(format!("/customers/groups/{}", group.id), group.into()))
}

/// Get a customer group.
///
/// Requires `customers.read` covering the group.
#[endpoint(
    get,
    path = "/groups/{id}",
    permission = "customers.read",
    params(("id" = Uuid, Path, description = "Id of the group.")),
    responses(
        (status = 200, description = "The group.", body = Data<CustomerGroupResponse>, etag),
        (status = 404, description = "No group with this id in your scope; code `customers.group_not_found`.", body = Problem),
    )
)]
async fn get_group(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CustomerGroupResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    Ok(tagged(service.get_group(&tenant, &principal, id).await?))
}

/// Change a customer group.
///
/// Requires `customers.groups.manage` covering the group.
#[endpoint(
    patch,
    path = "/groups/{id}",
    permission = "customers.groups.manage",
    params(("id" = Uuid, Path, description = "Id of the group."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the group since; otherwise `412`.")),
    request_body = UpdateCustomerGroupRequest,
    responses(
        (status = 200, description = "The group after the change.", body = Data<CustomerGroupResponse>, etag),
        (status = 403, description = "Missing permission `customers.groups.manage` (`permission_denied`), it does not cover this group (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No group with this id in your scope; code `customers.group_not_found`.", body = Problem),
        (status = 409, description = "The unit already has a group with this name; code `customers.group_name_taken`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the group changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn update_group(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateCustomerGroupRequest>,
) -> Result<Tagged<CustomerGroupResponse>, Error> {
    principal.may_attempt(&GROUPS_MANAGE)?;
    let expected = if_match.expected()?;
    let changes = input.changes()?;
    Ok(tagged(service.update_group(&tenant, &principal, id, changes, expected).await?))
}

/// Delete a customer group.
///
/// Requires `customers.groups.manage` covering the group. A group that still has customers is refused: deleting it would change their
/// prices.
#[endpoint(
    delete,
    path = "/groups/{id}",
    permission = "customers.groups.manage",
    params(("id" = Uuid, Path, description = "Id of the group."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the group is deleted only if nobody changed it since; otherwise `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Missing permission `customers.groups.manage` (`permission_denied`), it does not cover this group (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No group with this id in your scope; code `customers.group_not_found`.", body = Problem),
        (status = 409, description = "Customers are still in it; code `customers.group_in_use`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the group changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_group(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&GROUPS_MANAGE)?;
    service.delete_group(&tenant, &principal, id, if_match.expected()?).await?;
    Ok(NoContent)
}

/// Put customers in a group, or take them out.
///
/// Requires `customers.groups.manage` covering the group and every customer. A customer in another group moves to this one. When one id
/// is wrong nothing changes, and `errors` names its place.
#[endpoint(
    post,
    path = "/groups/{id}/members",
    permission = "customers.groups.manage",
    params(("id" = Uuid, Path, description = "Id of the group.")),
    request_body = CustomerMembersRequest,
    responses(
        (status = 200, description = "How many customers were put in and taken out.", body = Data<CustomerMembersResponse>),
        (status = 403, description = "Missing permission `customers.groups.manage` (`permission_denied`), it does not cover the group or a customer (`org_out_of_scope`), or a unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No group with this id in your scope; code `customers.group_not_found`.", body = Problem),
        (status = 422, description = "An id is not a customer you can see, or a list is too long; see `errors`.", body = Problem),
    )
)]
async fn change_group_members(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CustomerMembersRequest>,
) -> Result<Data<CustomerMembersResponse>, Error> {
    principal.may_attempt(&GROUPS_MANAGE)?;
    let done = service.change_group_members(&tenant, &principal, id, &input.into()).await?;
    Ok(Data { data: done.into() })
}
