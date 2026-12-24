//! Endpoint quản trị của danh sách bản tin, dưới `/api/v1/engage/newsletter/lists…`. Logic ở `lists.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged, etag};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::List;
use super::lists::{ListChanges, NewList};
use super::service::NewsletterService;
use crate::permissions::{NEWSLETTER_DELETE, NEWSLETTER_MANAGE, NEWSLETTER_READ};

pub(crate) fn routes(service: Arc<NewsletterService>) -> Routes {
    routes![list_lists, create_list, get_list, update_list, delete_list].with_state(service)
}

/// Phiên bản dạng chuỗi (`ETag` không dấu ngoặc kép).
pub(crate) fn version_string(version: Timestamp) -> String {
    etag(version).trim_matches('"').to_owned()
}

/// A newsletter list.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ListResponse {
    id: Uuid,
    /// Unit of the organization tree the list belongs to.
    org_id: Uuid,
    /// Name of the list for the website.
    #[schema(example = "weekly")]
    key: String,
    #[schema(example = "Weekly news")]
    name: String,
    description: String,
    /// Language of its mails: `vi` or `en`.
    #[schema(example = "vi")]
    locale: String,
    /// Visitors of the website can subscribe to it.
    public: bool,
    /// What readers agree to when they subscribe.
    #[schema(example = "Send me the weekly news by email.")]
    consent_text: String,
    /// Grows each time `consent_text` changes.
    consent_version: i32,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// The `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<List> for ListResponse {
    fn from(list: List) -> Self {
        ListResponse {
            id: list.id,
            org_id: list.org_id,
            key: list.key,
            name: list.name,
            description: list.description,
            locale: list.locale,
            public: list.public,
            consent_text: list.consent_text,
            consent_version: list.consent_version,
            created_at: list.created_at,
            updated_at: list.updated_at,
            version: version_string(list.updated_at),
        }
    }
}

fn tagged(list: List) -> Tagged<ListResponse> {
    Tagged { version: list.updated_at, data: list.into() }
}

/// A new list.
// Service kiểm mọi trường và báo mọi lỗi một lần, nên không có `#[validate]` ở đây.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateListRequest {
    /// Lower-case letters a-z and digits joined by `-`, at most 50 characters; unique. It cannot change.
    #[schema(example = "weekly")]
    pub key: String,
    /// 1 to 200 characters. Readers see it, also in mails.
    #[schema(example = "Weekly news")]
    pub name: String,
    /// At most 2000 characters.
    pub description: Option<String>,
    /// Language of its mails: `vi` or `en`. It cannot change.
    #[schema(example = "vi")]
    pub locale: String,
    /// Let visitors of the website subscribe; `false` when omitted.
    pub public: Option<bool>,
    /// What readers agree to when they tick the box: who sends what, how often, and that they can stop at any time. 1 to
    /// 2000 characters. The website must show exactly this text next to a box that is not ticked in advance.
    #[schema(
        example = "I agree that Shop Example sends me its weekly news by email. I can unsubscribe at any time."
    )]
    pub consent_text: String,
    /// Unit of the organization tree. Omitted: the only unit where you may manage newsletters; `org_required` when you
    /// work in several.
    pub org_id: Option<Uuid>,
}

impl From<CreateListRequest> for NewList {
    fn from(input: CreateListRequest) -> Self {
        NewList {
            key: input.key,
            name: input.name,
            description: input.description.unwrap_or_default(),
            locale: input.locale,
            public: input.public.unwrap_or(false),
            consent_text: input.consent_text,
            org_id: input.org_id,
        }
    }
}

/// Changes to a list; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateListRequest {
    /// 1 to 200 characters.
    name: Option<String>,
    /// At most 2000 characters.
    description: Option<String>,
    /// Let visitors of the website subscribe.
    public: Option<bool>,
    /// A new consent text, for the people who subscribe from now on. The proofs already stored keep the old text.
    consent_text: Option<String>,
}

impl From<UpdateListRequest> for ListChanges {
    fn from(input: UpdateListRequest) -> Self {
        ListChanges {
            name: input.name,
            description: input.description,
            public: input.public,
            consent_text: input.consent_text,
        }
    }
}

/// List newsletter lists.
///
/// Requires `engage.newsletter.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/newsletter/lists",
    permission = "engage.newsletter.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of lists.", body = Page<ListResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_lists(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<ListResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list_lists(&tenant, &principal, &request).await?.map(ListResponse::from))
}

/// Create a newsletter list.
///
/// Requires `engage.newsletter.manage`. A unit has at most 100 lists.
#[endpoint(
    post,
    path = "/newsletter/lists",
    permission = "engage.newsletter.manage",
    request_body = CreateListRequest,
    responses(
        (status = 201, description = "Created.", body = Data<ListResponse>),
        (status = 409, description = "The key is taken (`engage.newsletter_list_exists`), or the unit has too many lists (`engage.newsletter_too_many_lists`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_list(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateListRequest>,
) -> Result<Created<ListResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_MANAGE)?;
    let list = service.create_list(&tenant, &principal, input.into()).await?;
    let version = list.updated_at;
    let location = format!("/engage/newsletter/lists/{}", list.id);
    Ok(Created::new(location, list.into()).tagged(version))
}

/// Get a newsletter list.
///
/// Requires `engage.newsletter.read`.
#[endpoint(
    get,
    path = "/newsletter/lists/{id}",
    permission = "engage.newsletter.read",
    params(("id" = Uuid, Path, description = "Id of the list.")),
    responses(
        (status = 200, description = "The list.", body = Data<ListResponse>, etag),
        (status = 404, description = "No list with this id; code `engage.newsletter_list_not_found`.", body = Problem),
    )
)]
async fn get_list(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<ListResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_READ)?;
    Ok(tagged(service.get_list(&tenant, &principal, id).await?))
}

/// Change a newsletter list.
///
/// Requires `engage.newsletter.manage` and the `If-Match` header (the `ETag` you read, or `*`).
#[endpoint(
    patch,
    path = "/newsletter/lists/{id}",
    permission = "engage.newsletter.manage",
    params(("id" = Uuid, Path, description = "Id of the list."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the list since: `412`.")),
    request_body = UpdateListRequest,
    responses(
        (status = 200, description = "The list after the change.", body = Data<ListResponse>, etag),
        (status = 404, description = "No list with this id; code `engage.newsletter_list_not_found`.", body = Problem),
        (status = 412, description = "The list changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_list(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateListRequest>,
) -> Result<Tagged<ListResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_MANAGE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.update_list(&tenant, &principal, id, input.into(), expected).await?))
}

/// Delete a newsletter list and its subscriptions for good.
///
/// Requires `engage.newsletter.delete` and the `If-Match` header. The log of consents and refusals stays as long as the law
/// requires.
#[endpoint(
    delete,
    path = "/newsletter/lists/{id}",
    permission = "engage.newsletter.delete",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the list."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the list since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No list with this id; code `engage.newsletter_list_not_found`.", body = Problem),
        (status = 409, description = "A campaign of this list is scheduled or being sent; code `engage.newsletter_list_in_use`.", body = Problem),
        (status = 412, description = "The list changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_list(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&NEWSLETTER_DELETE)?;
    let expected = if_match.required()?;
    service.delete_list(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}
