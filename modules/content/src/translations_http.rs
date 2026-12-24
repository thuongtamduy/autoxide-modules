//! Endpoint REST và tool MCP của bản dịch. Handler: lấy vào → kiểm permission → gọi service → trả envelope; luật ở
//! `translations.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::http::{EntryResponse, EntrySummary, tagged};
use crate::permissions::{CONTENT_READ, CONTENT_WRITE};
use crate::service::EntryService;
use crate::tools::expected_version;
use crate::translations::NewTranslation;

pub(crate) fn routes(service: Arc<EntryService>) -> Routes {
    routes![create_translation, list_translations, detach_translation].with_state(service)
}

/// A translation to create: a new draft in another language. Fields left out are copied from the entry translated.
// Service kiểm các trường (báo mọi lỗi một lần); thân bài cần mảng tới 20000 phần tử như khi tạo mục.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[validate(max_items = 20_000)]
pub(crate) struct CreateTranslationRequest {
    /// Language of the translation (BCP 47): one of the languages enabled for the website, and one the group of
    /// translations does not have yet.
    #[schema(example = "en")]
    locale: String,
    /// Title, 1 to 200 characters. Omitted: the title of the entry translated.
    #[schema(example = "The road to Da Lat")]
    title: Option<String>,
    /// Lower-case letters a-z and digits joined by `-`, at most 200 characters. Omitted: made from the title (with
    /// `-2`, `-3`… when taken), as when creating an entry.
    slug: Option<String>,
    /// Short summary, at most 1000 characters. Omitted: the summary of the entry translated.
    excerpt: Option<String>,
    /// The body, same rules as when creating an entry. Omitted: the body of the entry translated.
    #[schema(value_type = Option<Object>)]
    body: Option<Value>,
}

impl From<CreateTranslationRequest> for NewTranslation {
    fn from(input: CreateTranslationRequest) -> Self {
        NewTranslation {
            locale: input.locale,
            title: input.title,
            slug: input.slug,
            excerpt: input.excerpt,
            body: input.body,
        }
    }
}

/// Translate a post or page.
///
/// Requires `content.write`. Creates a new draft entry in `locale`, in the same translation group as this one
/// (`translation_group_id`), with its own slug, status and publishing. Title, summary and body are copied from this
/// entry unless sent. A page's translation goes under the translation of its parent page in that language, which must
/// exist. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/entries/{id}/translations",
    permission = "content.write",
    params(("id" = Uuid, Path, description = "Id of the entry to translate.")),
    request_body = CreateTranslationRequest,
    responses(
        (status = 201, description = "The new translation (a draft).", body = Data<EntryResponse>),
        (status = 400, description = "The language is not enabled for the website; code `content.locale_not_allowed`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 412, description = "The entry kept changing while it was copied; code `precondition_failed`. Send it again.", body = Problem),
        (status = 409, description = "The group already has an entry in this language (code `content.translation_exists`), the entry is hidden for legal reasons (code `content.entry_restricted`), the parent page has no translation in this language (code `content.parent_not_translated`), the slug is taken (code `content.slug_taken`), or the parent's translation is already 5 levels deep (code `content.tree_too_deep`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`. At the top of the website a slug cannot be a language code; code `content.slug_is_locale`.", body = Problem),
    )
)]
async fn create_translation(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CreateTranslationRequest>,
) -> Result<Created<EntryResponse>, Error> {
    principal.may_attempt(&CONTENT_WRITE)?;
    let entry = service.create_translation(&tenant, &principal, id, input.into()).await?;
    Ok(Created::new(format!("/content/entries/{}", entry.id), entry.into()))
}

/// List the translations of a post or page.
///
/// Requires `content.read`. Every entry of its translation group, itself included, in any status, without bodies;
/// at most one per language. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/entries/{id}/translations",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the entry."), PageQuery),
    responses(
        (status = 200, description = "One page of the entries of the group.", body = Page<EntrySummary>),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_translations(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<EntrySummary>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list_translations(&tenant, &principal, id, &request).await?;
    Ok(page.map(EntrySummary::from))
}

/// Take a post or page out of its translation group.
///
/// Requires `content.write` and the `If-Match` header; a published entry also requires `content.publish` (the
/// language links of the website change at once). The entry gets a group of its own; the other translations stay
/// linked to each other. An entry already alone is returned unchanged. Sends `content.translation_detached`.
#[endpoint(
    post,
    path = "/entries/{id}/translations/detach",
    permission = "content.write",
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    responses(
        (status = 200, description = "The entry, in its own group.", body = Data<EntryResponse>, etag),
        (status = 403, description = "The entry is published and you lack `content.publish`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn detach_translation(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<EntryResponse>, Error> {
    principal.may_attempt(&CONTENT_WRITE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.detach_translation(&tenant, &principal, id, expected).await?))
}

/// A translation to create (tool).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[validate(max_items = 20_000)]
pub(crate) struct CreateTranslationInput {
    /// Id of the entry to translate.
    id: Uuid,
    /// Language of the translation (BCP 47): enabled for the website, and not yet in the group.
    locale: String,
    /// Title, 1 to 200 characters. Omitted: copied from the entry.
    title: Option<String>,
    /// Lower-case letters a-z and digits joined by `-`, at most 200 characters. Omitted: made from the title.
    slug: Option<String>,
    /// Short summary, at most 1000 characters. Omitted: copied from the entry.
    excerpt: Option<String>,
    /// The body (ProseMirror / Tiptap JSON), same rules as `create_draft`. Omitted: copied from the entry.
    #[schema(value_type = Option<Object>)]
    body: Option<Value>,
}

/// The translations of an entry, one page (tool).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTranslationsInput {
    /// Id of the entry.
    id: Uuid,
    /// Page size, 1 to 200.
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// An entry to take out of its translation group (tool).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DetachTranslationInput {
    /// Id of the entry.
    id: Uuid,
    /// The `version` of the entry you read, or `*`. If someone changed the entry since: `precondition_failed`.
    version: String,
}

/// Tool MCP: cùng service và permission với REST.
pub(crate) fn tools(service: &Arc<EntryService>) -> Vec<Tool> {
    let (create, list, detach) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "create_translation",
            "Translate a post or page: creates a new draft in `locale`, linked to the entry (same \
             `translation_group_id`). Title, summary and body are copied unless given — send them translated. A page's \
             translation goes under the translation of its parent (`content.parent_not_translated` when there is \
             none yet). The group already has that language: `content.translation_exists`. Returns the new entry.",
            move |tenant: TenantContext, principal: Principal, input: CreateTranslationInput| {
                let service = create.clone();
                // Qua MCP là một AI agent (nhãn AI, không tính là người duyệt; `ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let new = NewTranslation {
                        locale: input.locale,
                        title: input.title,
                        slug: input.slug,
                        excerpt: input.excerpt,
                        body: input.body,
                    };
                    let entry = service.create_translation(&tenant, &principal, input.id, new).await?;
                    Ok::<_, Error>(EntryResponse::from(entry))
                }
            },
        )
        .requires(CONTENT_WRITE),
        Tool::new(
            "list_translations",
            "List every entry of the translation group of a post or page (itself included, at most one per \
             language), without bodies; follow `pagination.next_cursor` for more. A language missing here has no \
             translation: never show another language in its place.",
            move |tenant: TenantContext, principal: Principal, input: ListTranslationsInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let page = service.list_translations(&tenant, &principal, input.id, &request).await?;
                    Ok::<Page<EntrySummary>, Error>(page.map(EntrySummary::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "detach_translation",
            "Take a post or page out of its translation group (it gets a group of its own; the others stay linked). \
             A published entry also needs the `content.publish` permission. Send the `version` you read. Returns the \
             entry with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: DetachTranslationInput| {
                let service = detach.clone();
                // Qua MCP là một AI agent: event ghi đúng loại bên gọi (`ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let entry =
                        service.detach_translation(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(EntryResponse::from(entry))
                }
            },
        )
        .requires(CONTENT_WRITE),
    ]
}
