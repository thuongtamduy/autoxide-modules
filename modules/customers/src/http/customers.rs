//! Hồ sơ khách phía quản trị: danh sách, tìm, tạo, xem, sửa, xoá, hồ sơ nghi trùng, gộp.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, NoStore, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::merge::{MergeInput, source_version};
use crate::permissions::{
    ACCOUNTS_DETACH, CUSTOMERS_DELETE, CUSTOMERS_MERGE, CUSTOMERS_READ, CUSTOMERS_WRITE,
};
use crate::service::{Change, CustomerFilter, CustomerService, CustomerView};
use crate::text::ProfileInput;

pub(crate) fn routes(service: Arc<CustomerService>) -> Routes {
    routes![
        list_customers,
        create_customer,
        search_customers,
        get_customer,
        update_customer,
        delete_customer,
        detach_account,
        list_duplicates,
        merge_customers
    ]
    .with_state(service)
}

/// A customer.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CustomerResponse {
    id: Uuid,
    /// The organization unit in charge of the customer; the root unit has the id of the tenant.
    org_id: Uuid,
    /// The account the customer signs in with, who sees this name, these contacts and the address book; `null`: a guest, or a customer
    /// entered by staff. The owner of an account types the name, email and phone, and nobody checked them: before you add an address or
    /// anything else for somebody you are talking to, make sure it is the same person.
    user_id: Option<Uuid>,
    #[schema(example = "Ada Example", extensions(("x-data-class" = json!("personal"))))]
    name: String,
    /// Typed by the customer or by staff; nobody proved that it is theirs.
    #[schema(example = "ada@example.com", extensions(("x-data-class" = json!("personal"))))]
    email: Option<String>,
    /// In international format; as for `email`.
    #[schema(example = "+84912345678", extensions(("x-data-class" = json!("personal"))))]
    phone: Option<String>,
    /// `YYYY-MM-DD`.
    #[schema(example = "1990-12-31", extensions(("x-data-class" = json!("personal"))))]
    birth_date: Option<String>,
    /// `female`, `male` or `other`.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    gender: Option<String>,
    /// Code of the language they prefer.
    #[schema(example = "vi")]
    locale: Option<String>,
    /// `active`, or `blocked`: the shop does not sell to them any more. The customer never sees it.
    #[schema(example = "active")]
    status: String,
    /// The group of the customer, which decides their price list.
    group_id: Option<Uuid>,
    /// The labels of the customer.
    label_ids: Vec<Uuid>,
    /// `self` (the customer), `staff` or `import`: who entered the data.
    #[schema(example = "staff")]
    source: String,
    /// Where imported data came from, as written by the person who imported it.
    source_note: Option<String>,
    /// Another customer record holds the same email address or phone number: maybe the same person. See
    /// `GET /customers/{id}/duplicates`.
    possible_duplicate: bool,
    /// `email`, `phone`: nobody checked that it is theirs. Typed by the owner of an account, now or before the account was detached; or
    /// written by an AI agent or another system, in such a record or in one that was then merged with it. Somebody who proves that it
    /// belongs to them may not be shown this record because of it. Confirm it with `checked`.
    unchecked: Vec<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the customer: the `ETag` of the REST responses, and the `version` MCP tools take.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<CustomerView> for CustomerResponse {
    fn from(view: CustomerView) -> Self {
        let row = view.customer;
        let unchecked = view.unchecked.kinds().into_iter().filter(|(_, typed)| *typed);
        let unchecked = unchecked.map(|(kind, _)| kind);
        CustomerResponse {
            id: row.id,
            org_id: row.org_id,
            user_id: row.user_id,
            name: row.name,
            email: row.email,
            phone: row.phone,
            birth_date: row.birth_date.map(|date| date.format("%Y-%m-%d")),
            gender: row.gender,
            locale: row.locale,
            status: row.status,
            group_id: row.group_id,
            label_ids: view.label_ids,
            source: row.source,
            source_note: row.source_note,
            possible_duplicate: row.duplicate_since.is_some(),
            unchecked: unchecked.map(str::to_owned).collect(),
            created_at: row.created_at,
            updated_at: row.updated_at,
            version: version_string(row.updated_at),
        }
    }
}

fn tagged(view: CustomerView) -> Tagged<CustomerResponse> {
    Tagged { version: view.customer.updated_at, data: view.into() }
}

/// Filters of the customer list.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
pub(crate) struct CustomerQuery {
    /// Only customers of exactly this organization unit.
    org_id: Option<Uuid>,
    /// `active` or `blocked`.
    status: Option<String>,
    /// Only customers of this group.
    group_id: Option<Uuid>,
    /// Only customers with this label.
    label_id: Option<Uuid>,
    /// `true`: only records that may be a duplicate of another one.
    duplicates: Option<bool>,
    /// Items per page, 1 to 200; 50 when omitted.
    limit: Option<String>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// List customers.
///
/// Requires `customers.read` (personal data; each read is logged); its scope decides which customers you see. To find one by name,
/// email or phone, use `POST /customers/search`.
#[endpoint(
    get,
    path = "/",
    permission = "customers.read",
    params(CustomerQuery),
    responses(
        (status = 200, description = "One page of customers.", body = Page<CustomerResponse>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_customers(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<CustomerQuery>,
) -> Result<NoStore<Page<CustomerResponse>>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let page = PageRequest::try_from(PageQuery::new(query.limit, query.cursor, query.order))?;
    let filter = CustomerFilter {
        org_id: query.org_id,
        status: query.status,
        group_id: query.group_id,
        label_id: query.label_id,
        duplicates: query.duplicates.unwrap_or(false),
    };
    let found = service.list(&tenant, &principal, &filter, &page).await?;
    Ok(NoStore(found.map(CustomerResponse::from)))
}

/// What to search customers for.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchCustomersRequest {
    /// 1 to 200 characters. A whole email address or phone number (written any usual way) finds exactly that one; otherwise every
    /// word must start a word of the name, email or phone, ignoring case and Vietnamese diacritics.
    #[schema(example = "0912 345 678")]
    pub q: String,
    /// Items per page, 1 to 200; 50 when omitted.
    #[schema(minimum = 1, maximum = 200)]
    pub limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    pub cursor: Option<String>,
}

/// Search customers.
///
/// Requires `customers.read` (personal data; each read is logged). A `POST`, so that names, addresses and phone numbers stay out of
/// request logs.
#[endpoint(
    post,
    path = "/search",
    permission = "customers.read",
    request_body = SearchCustomersRequest,
    responses(
        (status = 200, description = "One page of the customers found, best match first.", body = Page<CustomerResponse>),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn search_customers(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<SearchCustomersRequest>,
) -> Result<NoStore<Page<CustomerResponse>>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let limit = input.limit.map(|limit| limit.to_string());
    let page = PageRequest::try_from(PageQuery::new(limit, input.cursor, None))?;
    let found = service.search(&tenant, &principal, &input.q, &page).await?;
    Ok(NoStore(found.map(CustomerResponse::from)))
}

/// A new customer.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCustomerRequest {
    /// 1 to 200 characters.
    #[schema(example = "Ada Example")]
    pub name: String,
    /// Unique among the customers of the whole tenant.
    #[schema(example = "ada@example.com")]
    pub email: Option<String>,
    /// Written any usual way (`0912 345 678`, `+84 912…`); unique among the customers of the whole tenant.
    #[schema(example = "0912 345 678")]
    pub phone: Option<String>,
    /// `YYYY-MM-DD`, of a person aged 16 or more. Only when the tenant setting `customers.collect_birth_date` is on.
    #[schema(example = "1990-12-31")]
    pub birth_date: Option<String>,
    /// `female`, `male` or `other`. Only when the tenant setting `customers.collect_gender` is on.
    pub gender: Option<String>,
    /// Code of the language they prefer.
    #[schema(example = "vi")]
    pub locale: Option<String>,
    /// The organization unit in charge; you need `customers.write` there. Omit when you work in one unit only; otherwise
    /// `org_required`.
    pub org_id: Option<Uuid>,
}

impl CreateCustomerRequest {
    /// (nút, hồ sơ).
    pub(crate) fn split(self) -> (Option<Uuid>, ProfileInput) {
        let profile = ProfileInput {
            name: Some(self.name),
            email: self.email,
            phone: self.phone,
            birth_date: self.birth_date,
            gender: self.gender,
            locale: self.locale,
        };
        (self.org_id, profile)
    }
}

/// Add a customer.
///
/// Requires `customers.write` covering the unit. The customer has no account; a person who signs in to the website keeps a profile of
/// their own, which staff can merge with this one. An email or phone that only an account owner typed does not stop you: the customer is
/// added, and that profile is marked `possible_duplicate`; see `GET /customers/{id}/duplicates`.
#[endpoint(
    post,
    path = "/",
    permission = "customers.write",
    request_body = CreateCustomerRequest,
    responses(
        (status = 201, description = "Added.", body = Data<CustomerResponse>),
        (status = 403, description = "Missing permission `customers.write` (`permission_denied`), `org_id` is outside your scope (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 409, description = "Another customer has this email address (`customers.email_taken`) or phone number (`customers.phone_taken`).", body = Problem),
        (status = 422, description = "A value is invalid (see `errors`), or you work in several units and gave no `org_id` (`org_required`).", body = Problem),
    )
)]
async fn create_customer(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateCustomerRequest>,
) -> Result<Created<CustomerResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_WRITE)?;
    let (org, profile) = input.split();
    let view = service.create(&tenant, &principal, org, profile).await?;
    Ok(Created::new(format!("/customers/{}", view.customer.id), view.into()))
}

/// Get a customer.
///
/// Requires `customers.read` covering the customer (personal data; the read is logged).
#[endpoint(
    get,
    path = "/{id}",
    permission = "customers.read",
    params(("id" = Uuid, Path, description = "Id of the customer.")),
    responses(
        (status = 200, description = "The customer.", body = Data<CustomerResponse>, etag),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
    )
)]
async fn get_customer(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CustomerResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Changes to a customer. Omitted fields stay as they are; an empty string clears a field (the name excepted).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCustomerRequest {
    /// 1 to 200 characters.
    pub name: Option<String>,
    /// Unique among the customers of the whole tenant.
    pub email: Option<String>,
    /// Unique among the customers of the whole tenant.
    pub phone: Option<String>,
    /// `YYYY-MM-DD`, of a person aged 16 or more. Only when the tenant setting `customers.collect_birth_date` is on; clearing it always
    /// works.
    pub birth_date: Option<String>,
    /// `female`, `male` or `other`. Only when the tenant setting `customers.collect_gender` is on; clearing it always works.
    pub gender: Option<String>,
    /// Code of the language they prefer.
    pub locale: Option<String>,
    /// `active` or `blocked`.
    pub status: Option<String>,
    /// `email`, `phone`: you made sure that it belongs to this person, so it leaves `unchecked`. An email or phone that a person changes
    /// here counts as checked anyway; one that an AI agent or another system changes does not when the record has or once had an account,
    /// its own or that of a record merged into it. From then on, whoever proves that this email or phone is theirs may be shown the whole
    /// record, and may have it erased. Needs `If-Match` with the version you read. When another customer holds it: `409`. Only for a
    /// person: not for AI agents, service accounts or apps.
    #[serde(default)]
    pub checked: Vec<String>,
}

impl UpdateCustomerRequest {
    pub(crate) fn change(self) -> Change {
        let profile = ProfileInput {
            name: self.name,
            email: self.email,
            phone: self.phone,
            birth_date: self.birth_date,
            gender: self.gender,
            locale: self.locale,
        };
        Change { profile, status: self.status, checked: self.checked }
    }
}

/// Change a customer.
///
/// Requires `customers.write` and `customers.read` covering the customer (the answer holds personal data; logged as a read); its unit must
/// be active. The group and labels are changed with
/// `POST /customers/groups/{id}/members` and `POST /customers/labels/{id}/members`.
#[endpoint(
    patch,
    path = "/{id}",
    permission = "customers.write",
    params(("id" = Uuid, Path, description = "Id of the customer."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the customer since; otherwise `412`.")),
    request_body = UpdateCustomerRequest,
    responses(
        (status = 200, description = "The customer after the change.", body = Data<CustomerResponse>, etag),
        (status = 403, description = "Missing permission `customers.write` or `customers.read` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 409, description = "Another customer has this email address (`customers.email_taken`) or phone number (`customers.phone_taken`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the customer changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn update_customer(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateCustomerRequest>,
) -> Result<Tagged<CustomerResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_WRITE)?;
    let expected = if_match.expected()?;
    Ok(tagged(service.update(&tenant, &principal, id, input.change(), expected).await?))
}

/// What a deletion may take with it.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteQuery {
    /// `true`: also when the customer has points, a tier, spending that counts for one or an unfinished order in the
    /// loyalty programme, all of which are lost for good.
    #[serde(default)]
    lose_loyalty: bool,
}

/// Delete a customer for good.
///
/// Requires `customers.delete` covering the customer. The profile, addresses, notes, labels and points are gone at once and cannot be
/// restored. A customer with something to lose in the loyalty programme is only deleted with `lose_loyalty=true`; two records of one
/// person are merged instead. What other modules keep about them (orders) stays there. An AI agent's call waits for a person's approval (202). When the
/// person asked for their data to be erased, use the erasure of the `privacy` module, which reaches every module.
#[endpoint(
    delete,
    path = "/{id}",
    permission = "customers.delete",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the customer."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the customer is deleted only if nobody changed it since; otherwise `412`."), DeleteQuery),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Missing permission `customers.delete` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 409, description = "The customer has something to lose in the loyalty programme and `lose_loyalty` is not `true`; code `customers.loyalty_would_be_lost`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the customer changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_customer(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<DeleteQuery>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CUSTOMERS_DELETE)?;
    service.delete(&tenant, &principal, id, if_match.expected()?, query.lose_loyalty).await?;
    Ok(NoContent)
}

/// Detach the account from a customer.
///
/// For a person with two records that each have an account: detach the one they no longer use, then merge the records; points, tier,
/// orders and addresses all move. It happens when the account stayed with another tenant after a split, when the person made a new
/// account, and before two tenants that both know one account are merged. Requires `customers.accounts.detach` covering the customer.
/// The record stays as it is, but the owner of the account no longer sees it or its points, and starts a new, empty one when they save
/// their profile: make sure who it is first. An AI agent's call waits for a person's approval (202).
#[endpoint(
    delete,
    path = "/{id}/account",
    permission = "customers.accounts.detach",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the customer."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the account is detached only if nobody changed the customer since; otherwise `412`.")),
    responses(
        (status = 204, description = "Detached."),
        (status = 403, description = "Missing permission `customers.accounts.detach` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 409, description = "The customer has no account; code `customers.no_account`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the customer changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn detach_account(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&ACCOUNTS_DETACH)?;
    service.detach_account(&tenant, &principal, id, if_match.expected()?).await?;
    Ok(NoContent)
}

/// List the records that may be the same person.
///
/// The other customers you may see with the same email address or phone number. Requires `customers.read` (personal data; the read is
/// logged).
#[endpoint(
    get,
    path = "/{id}/duplicates",
    permission = "customers.read",
    params(("id" = Uuid, Path, description = "Id of the customer."), PageQuery),
    responses(
        (status = 200, description = "One page of customers with the same email address or phone number.", body = Page<CustomerResponse>),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_duplicates(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<NoStore<Page<CustomerResponse>>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let page = PageRequest::try_from(query)?;
    let found = service.duplicates(&tenant, &principal, id, &page).await?;
    Ok(NoStore(found.map(CustomerResponse::from)))
}

/// Which record to merge into this one, and how.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MergeCustomersRequest {
    /// The customer to merge into this one. That record is gone afterwards; its id keeps leading here.
    pub source_id: Uuid,
    /// The `version` of that customer you read, or `*`.
    pub source_version: String,
    /// Fields whose value comes from that customer even though this one has a value: `name`, `email`, `phone`, `birth_date`, `gender`,
    /// `locale`, `group_id`. A field this customer lacks is always filled. The value not kept is lost. Of two dates of
    /// birth the later one stays, unless `birth_date` is here: the person counts as the younger of the two.
    #[serde(default)]
    pub take: Vec<String>,
    /// Exactly one of the two signs in with an account: that person will then see the name, contacts and addresses of the other record.
    /// Send `true` when you made sure it is the same person: the email and phone of an account's profile were typed by them, and nobody
    /// checked them. It says nothing about these contacts: what no person wrote or checked before the merge is in
    /// `unchecked` after it, also when an AI agent or another system wrote it.
    #[serde(default)]
    pub account_verified: bool,
}

impl MergeCustomersRequest {
    pub(crate) fn input(self) -> Result<MergeInput, Error> {
        Ok(MergeInput {
            source: self.source_id,
            source_version: source_version(&self.source_version)?,
            take: self.take,
            account_verified: self.account_verified,
        })
    }
}

/// Merge another record into this customer.
///
/// Requires `customers.merge` and `customers.read` covering both, and `customers.groups.manage` covering both and their groups when the
/// two are not in the same group: the merge then changes what one of them pays. It cannot be undone. Addresses, notes and labels move here; the default addresses of this
/// customer stay the defaults; a block on either record stays. Two customers who both have an account cannot be merged. Other modules
/// follow the event `customers.customer_merged`. An AI agent's call waits for a person's approval (202).
#[endpoint(
    post,
    path = "/{id}/merge",
    permission = "customers.merge",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the customer that stays."), ("If-Match" = String, Header, description = "The `ETag` of the customer that stays, or `*`. Missing: `428`.")),
    request_body = MergeCustomersRequest,
    responses(
        (status = 200, description = "The customer after the merge.", body = Data<CustomerResponse>, etag),
        (status = 403, description = "Missing permission `customers.merge`, `customers.read` or, when their groups differ, `customers.groups.manage` (`permission_denied`), it does not cover one of them (`org_out_of_scope`), or a unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "One of the customers is not in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 409, description = "Both have an account (`customers.both_have_accounts`), an account would see the other record and `account_verified` is not `true` (`customers.account_not_verified`), the other one has a group or label of a unit that is not above the unit of this one (`customers.marks_out_of_reach`), or together they have too many addresses, labels or notes (`customers.too_many_addresses`, `customers.too_many_labels`, `customers.too_many_notes`).", body = Problem),
        (status = 412, description = "One of the two changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn merge_customers(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<MergeCustomersRequest>,
) -> Result<Tagged<CustomerResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_MERGE)?;
    let expected = if_match.required()?;
    let input = input.input()?;
    Ok(tagged(service.merge(&tenant, &principal, id, &input, expected).await?))
}
