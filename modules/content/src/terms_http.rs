//! Endpoint REST và tool MCP của chuyên mục / thẻ, dưới `/api/v1/content`. Handler: lấy dữ liệu vào → kiểm
//! permission → gọi service → trả envelope. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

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

use crate::permissions::{CONTENT_MANAGE, CONTENT_READ, CONTENT_WRITE};
use crate::terms::{
    NewTerm, TermChanges, TermFilter, TermKind, TermService, TermText, TermWithTexts, TextInput,
};

pub(crate) fn routes(service: Arc<TermService>) -> Routes {
    routes![
        list_terms,
        create_term,
        get_term,
        update_term,
        move_term,
        delete_term,
        get_entry_terms,
        set_entry_terms,
    ]
    .with_state(service)
}

/// Kind of a term.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TermKindParam {
    /// A category: can have a parent category.
    Category,
    /// A tag: flat.
    Tag,
}

impl From<TermKindParam> for TermKind {
    fn from(kind: TermKindParam) -> Self {
        match kind {
            TermKindParam::Category => TermKind::Category,
            TermKindParam::Tag => TermKind::Tag,
        }
    }
}

/// Name, slug and description of a term in one language.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TermTextResponse {
    /// Language (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    #[schema(example = "Du lịch")]
    name: String,
    /// Last part of the address; unique among terms of the same kind in the same language.
    #[schema(example = "du-lich")]
    slug: String,
    /// Empty when not set.
    description: String,
    /// AI label of the name and description in this language: `none`, `ai_assisted` (an AI helped) or `ai_generated`
    /// (an AI wrote them). It shows at once on the website, with them.
    #[schema(example = "none")]
    ai_label: String,
}

impl From<TermText> for TermTextResponse {
    fn from(text: TermText) -> Self {
        TermTextResponse {
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            description: text.description,
            ai_label: text.ai_label,
        }
    }
}

/// A category or tag.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TermResponse {
    id: Uuid,
    /// `category` or `tag`.
    #[schema(example = "category")]
    kind: String,
    /// The parent category; `null` for a root category and for every tag.
    parent_id: Option<Uuid>,
    /// Name, slug and description per language, ordered by language.
    translations: Vec<TermTextResponse>,
    /// Unit of the organization tree (website) this belongs to; the tenant's root unit when shared by the whole tenant.
    org_id: Uuid,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the term (changes with every edit): the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<TermWithTexts> for TermResponse {
    fn from(full: TermWithTexts) -> Self {
        TermResponse {
            id: full.term.id,
            kind: full.term.kind,
            parent_id: full.term.parent_id,
            translations: full.texts.into_iter().map(TermTextResponse::from).collect(),
            org_id: full.term.org_id,
            created_at: full.term.created_at,
            updated_at: full.term.updated_at,
            version: autoxide_kernel::version::etag(full.term.updated_at)
                .trim_matches('"')
                .to_owned(),
        }
    }
}

fn tagged(full: TermWithTexts) -> Tagged<TermResponse> {
    Tagged { version: full.term.updated_at, data: full.into() }
}

/// Text of a term in one language, as you send it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TermTextRequest {
    /// Language code (BCP 47), e.g. `vi` or `en`.
    #[schema(example = "vi")]
    locale: String,
    /// Name, 1 to 200 characters, no line breaks or invisible characters. Always required, also when you only change the slug or description of a language.
    #[schema(example = "Du lịch")]
    name: String,
    /// Lower-case letters a-z and digits joined by `-`. Omitted: made from the name without accents (when you edit a
    /// language that already exists: the slug stays).
    slug: Option<String>,
    /// Description, at most 2000 characters, no invisible characters (when you edit: omitted keeps it, an empty string clears it).
    description: Option<String>,
    /// AI label of this language: `none`, `ai_assisted` or `ai_generated`. Omitted: it stays (`none` for a new
    /// language). Texts sent by an AI agent are always `ai_generated`; only a person with `content.publish` can lower
    /// the label (`content.ai_label_locked`).
    ai_label: Option<String>,
}

impl From<TermTextRequest> for TextInput {
    fn from(text: TermTextRequest) -> Self {
        TextInput {
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            description: text.description,
            ai_label: text.ai_label,
        }
    }
}

/// A new category or tag.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateTermRequest {
    /// `category` or `tag`.
    kind: TermKindParam,
    /// Parent category (categories only). At most 5 levels deep.
    parent_id: Option<Uuid>,
    /// At least one and at most 20 languages, each enabled for the website (`content.locales`).
    translations: Vec<TermTextRequest>,
    /// Unit of the organization tree (website). Left out: the only unit where you may manage it (the tenant's root
    /// when you may everywhere); `org_required` when you work in several.
    org_id: Option<Uuid>,
}

/// Changes to the texts of a term; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateTermRequest {
    /// Languages to add or change (matched by `locale`). One to add must be enabled for the website
    /// (`content.locales`); one the term already has can be sent even after the website turned it off.
    #[serde(default)]
    translations: Vec<TermTextRequest>,
    /// Languages to remove (at most 20). A term keeps at least one.
    #[serde(default)]
    remove_locales: Vec<String>,
}

/// Where to put a category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveTermRequest {
    /// The new parent category; `null` makes it a root category.
    parent_id: Option<Uuid>,
}

/// Filters of the list of terms.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct TermListQuery {
    /// Only terms of this kind.
    #[param(inline)]
    kind: Option<TermKindParam>,
    /// Only the direct children of this category. Not together with `root`.
    parent_id: Option<Uuid>,
    /// `true`: only the root categories (those without a parent; no tags). Not together with `parent_id` or
    /// `kind=tag`.
    #[serde(default)]
    root: bool,
}

/// List categories and tags.
///
/// Requires `content.read`. Newest first unless `order=asc`. `root=true` lists the root categories, `parent_id` the
/// direct children of one: together they walk the category tree level by level. A category under a parent outside your
/// scope is not a root category: if you work in some units only, list `kind=category` to get every category you can
/// read, with its `parent_id`.
#[endpoint(
    get,
    path = "/terms",
    permission = "content.read",
    params(TermListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of terms.", body = Page<TermResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_terms(
    State(service): State<Arc<TermService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<TermListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<TermResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    let filter = TermFilter {
        kind: filter.kind.map(TermKind::from),
        parent_id: filter.parent_id,
        root: filter.root,
    };
    Ok(service.list(&tenant, &principal, &filter, &request).await?.map(TermResponse::from))
}

/// Create a category or tag.
///
/// Requires `content.manage`. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/terms",
    permission = "content.manage",
    request_body = CreateTermRequest,
    responses(
        (status = 201, description = "Created.", body = Data<TermResponse>),
        (status = 400, description = "A language is not enabled for the website; code `content.locale_not_allowed`.", body = Problem),
        (status = 403, description = "An AI agent sent an `ai_label` below `ai_generated`; code `content.ai_label_locked`.", body = Problem),
        (status = 409, description = "The slug is taken (`content.term_slug_taken`) or the category would be deeper than 5 levels (`content.term_too_deep`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_term(
    State(service): State<Arc<TermService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateTermRequest>,
) -> Result<Created<TermResponse>, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let new = NewTerm {
        kind: input.kind.into(),
        parent_id: input.parent_id,
        texts: input.translations.into_iter().map(TextInput::from).collect(),
        org_id: input.org_id,
    };
    let term = service.create(&tenant, &principal, new).await?;
    Ok(Created::new(format!("/content/terms/{}", term.term.id), term.into()))
}

/// Get a category or tag.
///
/// Requires `content.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/terms/{id}",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the term.")),
    responses(
        (status = 200, description = "The term.", body = Data<TermResponse>, etag),
        (status = 404, description = "No term with this id; code `content.term_not_found`.", body = Problem),
    )
)]
async fn get_term(
    State(service): State<Arc<TermService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<TermResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Change the texts of a category or tag.
///
/// Requires `content.manage` and the `If-Match` header (the `ETag` you read, or `*`).
#[endpoint(
    patch,
    path = "/terms/{id}",
    permission = "content.manage",
    params(("id" = Uuid, Path, description = "Id of the term."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the term since: `412`.")),
    request_body = UpdateTermRequest,
    responses(
        (status = 200, description = "The term after the change.", body = Data<TermResponse>, etag),
        (status = 400, description = "A language the term does not have yet is not enabled for the website; code `content.locale_not_allowed`.", body = Problem),
        (status = 403, description = "Lowering an `ai_label` without being a person with `content.publish`; code `content.ai_label_locked`.", body = Problem),
        (status = 404, description = "No term with this id; code `content.term_not_found`.", body = Problem),
        (status = 409, description = "The slug is taken; code `content.term_slug_taken`. An editor made a redirect at the new address (code `content.path_has_redirect`), another website of the tenant has a redirect there (code `content.path_reserved`) or at the address it leaves (code `content.old_path_reserved`), or the new address is the one of an entry hidden for legal reasons (code `content.entry_restricted`).", body = Problem),
        (status = 412, description = "The term changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_term(
    State(service): State<Arc<TermService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateTermRequest>,
) -> Result<Tagged<TermResponse>, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let expected = if_match.required()?;
    let changes = TermChanges {
        upsert: input.translations.into_iter().map(TextInput::from).collect(),
        remove_locales: input.remove_locales,
    };
    Ok(tagged(service.update(&tenant, &principal, id, changes, expected).await?))
}

/// Move a category under another category, or to the root.
///
/// Requires `content.manage` and the `If-Match` header. A category cannot go under itself or one of its
/// subcategories (`content.term_cycle`), and the tree is at most 5 levels deep (`content.term_too_deep`).
#[endpoint(
    post,
    path = "/terms/{id}/move",
    permission = "content.manage",
    params(("id" = Uuid, Path, description = "Id of the category."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the term since: `412`.")),
    request_body = MoveTermRequest,
    responses(
        (status = 200, description = "The category after the move.", body = Data<TermResponse>, etag),
        (status = 404, description = "No term with this id; code `content.term_not_found`.", body = Problem),
        (status = 409, description = "The move makes a loop (`content.term_cycle`) or is too deep (`content.term_too_deep`).", body = Problem),
        (status = 412, description = "The term changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The parent does not exist, or the term is a tag; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn move_term(
    State(service): State<Arc<TermService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<MoveTermRequest>,
) -> Result<Tagged<TermResponse>, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.move_term(&tenant, &principal, id, input.parent_id, expected).await?))
}

/// Delete a category or tag.
///
/// Requires `content.manage`. Posts and pages that carry it just lose it. A category that still has
/// subcategories cannot be deleted (`content.term_has_children`). No `If-Match`: nothing is overwritten.
#[endpoint(
    delete,
    path = "/terms/{id}",
    permission = "content.manage",
    params(("id" = Uuid, Path, description = "Id of the term.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No term with this id; code `content.term_not_found`.", body = Problem),
        (status = 409, description = "The category has subcategories; code `content.term_has_children`.", body = Problem),
    )
)]
async fn delete_term(
    State(service): State<Arc<TermService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    service.delete(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// The categories and tags of a post or page, in order.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EntryTermsResponse {
    entry_id: Uuid,
    /// In the order they were set; the first category is the main one.
    terms: Vec<TermResponse>,
}

/// Replace the terms of a post or page.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetEntryTermsRequest {
    /// Ids of the categories and tags, at most 100, no repeats. The first category is the main one. An empty
    /// list removes them all.
    term_ids: Vec<Uuid>,
}

/// List the categories and tags of a post or page.
///
/// Requires `content.read`.
#[endpoint(
    get,
    path = "/entries/{id}/terms",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 200, description = "The terms, in order.", body = Data<EntryTermsResponse>),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
    )
)]
async fn get_entry_terms(
    State(service): State<Arc<TermService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<EntryTermsResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(Data { data: entry_terms_response(id, service.entry_terms(&tenant, &principal, id).await?) })
}

/// Set the categories and tags of a post or page.
///
/// Requires `content.write`, plus `content.publish` when the entry is published (the terms show at once on the
/// published version), and the `If-Match` header with the entry's `ETag`. Replaces the whole list. The entry gets a
/// new version: the `ETag` of this response.
#[endpoint(
    put,
    path = "/entries/{id}/terms",
    permission = "content.write",
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` of the entry you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    request_body = SetEntryTermsRequest,
    responses(
        (status = 200, description = "The terms after the change, in order; `ETag` is the new version of the entry.", body = Data<EntryTermsResponse>, etag),
        (status = 403, description = "The entry is published and you lack `content.publish`; code `permission_denied`, or `org_out_of_scope` when you hold it in other units only.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A term does not exist, or the list is too long or has repeats; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_entry_terms(
    State(service): State<Arc<TermService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetEntryTermsRequest>,
) -> Result<Tagged<EntryTermsResponse>, Error> {
    principal.may_attempt(&CONTENT_WRITE)?;
    let expected = if_match.required()?;
    let (terms, version) =
        service.set_entry_terms(&tenant, &principal, id, input.term_ids, expected).await?;
    Ok(Tagged { version, data: entry_terms_response(id, terms) })
}

fn entry_terms_response(entry_id: Uuid, terms: Vec<TermWithTexts>) -> EntryTermsResponse {
    EntryTermsResponse { entry_id, terms: terms.into_iter().map(TermResponse::from).collect() }
}

/// A term to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TermId {
    /// Id of the term.
    pub(crate) id: Uuid,
}

/// Filters of the list of terms (tool).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTermsInput {
    /// Only terms of this kind: `category` or `tag`.
    kind: Option<String>,
    /// Only the direct children of this category. Not together with `root`.
    parent_id: Option<Uuid>,
    /// `true`: only the root categories (those without a parent; no tags). Not together with `parent_id` or the kind
    /// `tag`.
    root: Option<bool>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// Tool MCP không được lồng kiểu schema khác (`$ref`), nên loại là chuỗi thường, tự kiểm.
pub(crate) fn kind_named(kind: &str) -> Result<TermKind, Error> {
    match kind {
        "category" => Ok(TermKind::Category),
        "tag" => Ok(TermKind::Tag),
        _ => Err(Error::validation(vec![FieldError::new(
            "kind",
            "invalid",
            "must be `category` or `tag`",
        )])),
    }
}

/// Tool MCP đọc: cùng service và permission với REST. Tool ghi ở `tools_manage.rs`.
pub(crate) fn tools(service: &Arc<TermService>) -> Vec<Tool> {
    let (list, get) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_terms",
            "List categories and tags, newest first; follow `pagination.next_cursor` for more. `root` lists the root \
             categories, `parent_id` the direct children of one. A category under a parent outside your scope is not \
             a root category: list the kind `category` to get every one you can read.",
            move |tenant: TenantContext, principal: Principal, input: ListTermsInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let kind = input.kind.as_deref().map(kind_named).transpose()?;
                    let filter = TermFilter {
                        kind,
                        parent_id: input.parent_id,
                        root: input.root.unwrap_or(false),
                    };
                    let page = service.list(&tenant, &principal, &filter, &request).await?;
                    Ok::<Page<TermResponse>, Error>(page.map(TermResponse::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "get_term",
            "Get one category or tag by id, with its texts in every language and its `version`.",
            move |tenant: TenantContext, principal: Principal, input: TermId| {
                let service = get.clone();
                async move {
                    Ok::<_, Error>(TermResponse::from(
                        service.get(&tenant, &principal, input.id).await?,
                    ))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
    ]
}
