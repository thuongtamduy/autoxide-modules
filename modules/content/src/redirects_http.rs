//! Endpoint REST và tool MCP của chuyển hướng, dưới `/api/v1/content/redirects`. Handler: lấy dữ liệu vào → kiểm
//! permission → gọi service → trả envelope. Đọc cần `content.read` (như chuyên mục / thẻ), ghi cần `content.manage`.
//! Chưa có endpoint công khai (website tra "nguồn → đích" qua `resolve` của C12, dùng `RedirectService::lookup`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::permissions::{CONTENT_MANAGE, CONTENT_READ};
use crate::redirects::{
    CATEGORIES, NewRedirect, POSTS, Redirect, RedirectChanges, RedirectScope, RedirectService,
    RedirectSource, SITE, TAGS,
};

pub(crate) fn routes(service: Arc<RedirectService>) -> Routes {
    routes![list_redirects, create_redirect, get_redirect, update_redirect, delete_redirect]
        .with_state(service)
}

/// A redirect from an old address of the website.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RedirectResponse {
    id: Uuid,
    /// Language of the website the redirect belongs to.
    #[schema(example = "vi")]
    locale: String,
    /// The old address, normalized: starts with `/`, no query, no trailing `/`, `%XX` decoded where safe.
    #[schema(example = "/tin-cu")]
    from_path: String,
    /// Where readers go: a path or an `http(s)` address, ASCII only (other characters as `%XX`). `null` for 410. A
    /// path of a `site` redirect is an address of the website, ready for a `Location` header; a path of a `post`,
    /// `category` or `tag` redirect is the address of such a thing, to put under the website's prefix for it like
    /// `from_path`.
    #[schema(example = "/tin-moi")]
    to_url: Option<String>,
    /// 301, 302, 307, 308, or 410 (gone: no target).
    #[schema(example = 301)]
    status_code: i32,
    #[schema(inline)]
    source: RedirectSource,
    #[schema(inline)]
    scope: RedirectScope,
    /// For `auto` redirects: the entry whose old address this is.
    entry_id: Option<Uuid>,
    /// For `auto` redirects: the category or tag whose old address this is.
    term_id: Option<Uuid>,
    /// Unit of the organization tree (website) this belongs to; the tenant's root unit when shared by the whole tenant.
    org_id: Uuid,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the redirect (changes with every edit): the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Redirect> for RedirectResponse {
    fn from(redirect: Redirect) -> Self {
        RedirectResponse {
            id: redirect.id,
            locale: redirect.locale,
            from_path: redirect.from_path,
            to_url: redirect.to_url,
            status_code: redirect.status_code,
            source: RedirectSource::stored(&redirect.source),
            scope: RedirectScope::stored(&redirect.scope),
            entry_id: redirect.entry_id,
            term_id: redirect.term_id,
            org_id: redirect.org_id,
            created_at: redirect.created_at,
            updated_at: redirect.updated_at,
            version: autoxide_kernel::version::etag(redirect.updated_at)
                .trim_matches('"')
                .to_owned(),
        }
    }
}

fn tagged(redirect: Redirect) -> Tagged<RedirectResponse> {
    Tagged { version: redirect.updated_at, data: redirect.into() }
}

/// A new redirect.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateRedirectRequest {
    /// Language; omitted: the default language of the website.
    locale: Option<String>,
    /// The old address: a path starting with `/`. The query, the fragment and a trailing `/` are dropped.
    #[schema(example = "/tin-cu")]
    from_path: String,
    /// Where readers go: a path starting with a single `/`, or an `http://` / `https://` address. Required unless
    /// `status_code` is 410; not allowed with 410. A path is an address in the language of the redirect: the prefix
    /// of that language (`/en/a` on an `en` redirect) is dropped, readers get it back.
    #[schema(example = "/tin-moi")]
    to_url: Option<String>,
    /// 301 (default), 302, 307, 308, or 410.
    #[serde(default = "permanent")]
    #[schema(example = 301)]
    status_code: i32,
    /// Unit of the organization tree (website). Left out: the only unit where you may manage it (the tenant's root
    /// when you may everywhere); `org_required` when you work in several.
    org_id: Option<Uuid>,
}

fn permanent() -> i32 {
    301
}

/// Changes to a redirect; omitted fields stay as they are. Changing to 410 drops the target; changing from 410 to
/// another status needs `to_url`.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateRedirectRequest {
    /// New language.
    locale: Option<String>,
    /// New old address, same rules as on creation.
    from_path: Option<String>,
    /// New target, same rules as on creation. The `scope` does not change: on a `post` redirect a path is the address
    /// of a post, on a `category` or `tag` redirect of a category or tag.
    to_url: Option<String>,
    /// New status: 301, 302, 307, 308, or 410.
    status_code: Option<i32>,
}

/// Filters of the list of redirects.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct RedirectListQuery {
    /// Only redirects of this language.
    locale: Option<String>,
}

/// List redirects.
///
/// Requires `content.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/redirects",
    permission = "content.read",
    params(RedirectListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of redirects.", body = Page<RedirectResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_redirects(
    State(service): State<Arc<RedirectService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<RedirectListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<RedirectResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list(&tenant, &principal, filter.locale.as_deref(), &request).await?;
    Ok(page.map(RedirectResponse::from))
}

/// Create a redirect.
///
/// Requires `content.manage`. It is a `site` redirect; an `auto` redirect from the same address is replaced.
/// Refused when it would lead back to its own address (`content.redirect_loop`) or make
/// readers follow more than 5 redirects in a row (`content.redirect_chain_too_long`). Retry safely with an
/// `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/redirects",
    permission = "content.manage",
    request_body = CreateRedirectRequest,
    responses(
        (status = 201, description = "Created.", body = Data<RedirectResponse>),
        (status = 400, description = "The language is not enabled; code `content.locale_not_allowed`.", body = Problem),
        (status = 409, description = "A redirect from this address already exists (code `content.redirect_exists`), the address is a former one of an entry hidden for legal reasons (code `content.entry_restricted`), a loop (code `content.redirect_loop`), or a chain that is too long (code `content.redirect_chain_too_long`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_redirect(
    State(service): State<Arc<RedirectService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateRedirectRequest>,
) -> Result<Created<RedirectResponse>, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let input = NewRedirect {
        locale: input.locale,
        from_path: input.from_path,
        to_url: input.to_url,
        status_code: input.status_code,
        org_id: input.org_id,
    };
    let redirect = service.create(&tenant, &principal, input).await?;
    Ok(Created::new(format!("/content/redirects/{}", redirect.id), redirect.into()))
}

/// Get a redirect.
///
/// Requires `content.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/redirects/{id}",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the redirect.")),
    responses(
        (status = 200, description = "The redirect.", body = Data<RedirectResponse>, etag),
        (status = 404, description = "No redirect with this id; code `content.redirect_not_found`.", body = Problem),
    )
)]
async fn get_redirect(
    State(service): State<Arc<RedirectService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<RedirectResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Change a redirect.
///
/// Requires `content.manage` and the `If-Match` header (the `ETag` you read, or `*`). A changed redirect is `manual`,
/// even if the server wrote it.
#[endpoint(
    patch,
    path = "/redirects/{id}",
    permission = "content.manage",
    params(("id" = Uuid, Path, description = "Id of the redirect."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the redirect since: `412`.")),
    request_body = UpdateRedirectRequest,
    responses(
        (status = 200, description = "The redirect after the change.", body = Data<RedirectResponse>, etag),
        (status = 400, description = "The language is not enabled; code `content.locale_not_allowed`.", body = Problem),
        (status = 404, description = "No redirect with this id; code `content.redirect_not_found`.", body = Problem),
        (status = 409, description = "Another redirect from this address, a loop, a chain that is too long, or a former address of an entry hidden for legal reasons (`content.entry_restricted`); see the code.", body = Problem),
        (status = 412, description = "The redirect changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_redirect(
    State(service): State<Arc<RedirectService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateRedirectRequest>,
) -> Result<Tagged<RedirectResponse>, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let expected = if_match.required()?;
    let changes = RedirectChanges {
        locale: input.locale,
        from_path: input.from_path,
        to_url: input.to_url,
        status_code: input.status_code,
    };
    Ok(tagged(service.update(&tenant, &principal, id, changes, expected).await?))
}

/// Delete a redirect.
///
/// Requires `content.manage` and the `If-Match` header. The old address stops redirecting.
#[endpoint(
    delete,
    path = "/redirects/{id}",
    permission = "content.manage",
    params(("id" = Uuid, Path, description = "Id of the redirect."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the redirect since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No redirect with this id; code `content.redirect_not_found`.", body = Problem),
        (status = 409, description = "The address is a former one of an entry hidden for legal reasons, which must keep answering `451`; code `content.entry_restricted`.", body = Problem),
        (status = 412, description = "The redirect changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_redirect(
    State(service): State<Arc<RedirectService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let expected = if_match.required()?;
    service.delete(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

// ---- tool MCP -------------------------------------------------------------------------------------------------

/// A redirect to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RedirectId {
    /// Id of the redirect.
    pub(crate) id: Uuid,
}

/// Filters of the list of redirects (tool).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListRedirectsInput {
    /// Only redirects of this language.
    locale: Option<String>,
    /// Page size, 1 to 200.
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// An address to look up.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FindRedirectInput {
    /// The address as a reader would request it (query, trailing `/` and `%XX` are fine).
    path: String,
    /// Language; omitted: the default language of the website.
    locale: Option<String>,
    #[schema(inline, value_type = Option<RedirectScope>)]
    scope: Option<String>,
}

/// The redirect that answers an address, if any.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FoundRedirect {
    /// `null` when no redirect starts at this address.
    redirect: Option<RedirectResponse>,
}

/// Tool MCP đọc: cùng service và permission với REST. Tool ghi ở `tools_manage.rs`.
pub(crate) fn tools(service: &Arc<RedirectService>) -> Vec<Tool> {
    let (list, get, find) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_redirects",
            "List redirects (old address → new address, or 410), newest first; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListRedirectsInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let page = service.list(&tenant, &principal, input.locale.as_deref(), &request).await?;
                    Ok::<Page<RedirectResponse>, Error>(page.map(RedirectResponse::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "get_redirect",
            "Get one redirect by id, with its `version`.",
            move |tenant: TenantContext, principal: Principal, input: RedirectId| {
                let service = get.clone();
                async move {
                    Ok::<_, Error>(RedirectResponse::from(service.get(&tenant, &principal, input.id).await?))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "find_redirect",
            "Find the redirect that starts at an address (as a reader would request it): of the website (`scope` \
             `site`, the default), or of a post, category or tag without the website's prefix for it (`scope` `post`, \
             `category` or `tag`).",
            move |tenant: TenantContext, principal: Principal, input: FindRedirectInput| {
                let service = find.clone();
                async move {
                    let scope = match input.scope.as_deref().map(str::trim) {
                        None | Some(SITE) => SITE,
                        Some(POSTS) => POSTS,
                        Some(CATEGORIES) => CATEGORIES,
                        Some(TAGS) => TAGS,
                        Some(_) => {
                            return Err(Error::validation(vec![FieldError::new(
                                "scope",
                                "invalid",
                                "must be `site`, `post`, `category` or `tag`",
                            )]));
                        }
                    };
                    let locale = service.lookup_locale(&tenant, input.locale.as_deref()).await?;
                    let found =
                        service.find_for(&tenant, &principal, scope, &locale, &input.path).await?;
                    Ok::<_, Error>(FoundRedirect { redirect: found.map(RedirectResponse::from) })
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
    ]
}
