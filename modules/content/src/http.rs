//! Endpoint REST của module, dưới `/api/v1/content` (module chỉ khai phần đuôi). Handler: lấy dữ liệu vào → kiểm
//! permission → gọi service → trả envelope. Dòng `///` và `description` vào tài liệu OpenAPI, viết cho người gọi API
//! (tiếng Anh).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::body;
use crate::permissions::{
    CONTENT_DELETE, CONTENT_DELETE_OWN, CONTENT_READ, CONTENT_WRITE, CONTENT_WRITE_OWN,
};
use crate::service::{
    Entry, EntryChanges, EntryFilter, EntryKind, EntryListing, EntryService, NewEntry,
};

// `with_state`: mọi handler nhận service qua `State(…)`. Service nằm sau `Arc` (con trỏ chia sẻ có đếm tham chiếu):
// mỗi request chỉ sao con trỏ, không sao service.
pub(crate) fn routes(service: Arc<EntryService>) -> Routes {
    routes![list_entries, create_entry, get_entry, update_entry, delete_entry].with_state(service)
}

/// Kind of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    /// A post: dated, listed in feeds.
    Post,
    /// A page: a standing part of the site (about, contact…).
    Page,
}

impl From<Kind> for EntryKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Post => EntryKind::Post,
            Kind::Page => EntryKind::Page,
        }
    }
}

/// A post or page, with its body.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EntryResponse {
    id: Uuid,
    /// `post` or `page`.
    #[schema(example = "post")]
    kind: String,
    /// Language of the entry (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    #[schema(example = "Đường đến Đà Lạt")]
    title: String,
    /// Last part of the address; unique among entries of the same kind and language.
    #[schema(example = "duong-den-da-lat")]
    slug: String,
    /// Parent page (pages only); `null` at the top.
    parent_id: Option<Uuid>,
    /// Address of the draft: the slugs of the parent pages, then its own. The address readers use is that of the
    /// published version, made from the published slugs (it changes when the entry is published again).
    #[schema(example = "/gioi-thieu/doi-ngu")]
    path: String,
    /// Short summary; empty when not set.
    excerpt: String,
    /// The body: a ProseMirror / Tiptap JSON document (`{"type": "doc", "content": [...]}`), as checked on save. Render
    /// every string in it as text, never as HTML.
    #[schema(value_type = Object, example = json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Xin chào."}]}]}))]
    body: Value,
    /// Words in the body (captions included).
    #[schema(example = 2)]
    word_count: i32,
    /// Minutes to read the body, rounded up; 0 when it has no words.
    #[schema(example = 1)]
    reading_time_minutes: i32,
    /// `draft`, `published` (readers see its published version) or `archived`.
    #[schema(example = "draft")]
    status: String,
    /// Whether the draft has changes readers do not see yet: `true` only while published, after the draft was
    /// changed. Publish again to show them.
    has_unpublished_changes: bool,
    /// Publication date: the first time it was published (kept when taken down and published again); `null` when
    /// never published.
    published_at: Option<Timestamp>,
    /// The user who created it; `null` once that account is deleted.
    created_by: Option<Uuid>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Translation group: the entries with the same content in other languages share it (at most one per language;
    /// `GET /entries/{id}/translations` lists them).
    translation_group_id: Uuid,
    /// Unit of the organization tree (website) the entry belongs to; the tenant's root unit for content shared by
    /// the whole tenant.
    org_id: Uuid,
    /// Hidden from readers for legal reasons (`GET /restrictions?entry_id=…` tells why): its address answers `451`, and it
    /// cannot be published, deleted or transferred until every restriction is lifted.
    restricted: bool,
    /// Version of the entry (changes with every edit): the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Entry> for EntryResponse {
    fn from(entry: Entry) -> Self {
        let body = stored_body(&entry);
        EntryResponse {
            body,
            word_count: entry.word_count,
            reading_time_minutes: entry.reading_time_minutes,
            version: version(entry.updated_at),
            id: entry.id,
            kind: entry.kind,
            locale: entry.locale,
            title: entry.title,
            slug: entry.slug,
            parent_id: entry.parent_id,
            path: entry.path,
            excerpt: entry.excerpt,
            status: entry.status,
            has_unpublished_changes: entry.has_unpublished_changes,
            published_at: entry.published_at,
            created_by: entry.created_by,
            created_at: entry.created_at,
            updated_at: entry.updated_at,
            translation_group_id: entry.translation_group_id,
            org_id: entry.org_id,
            restricted: entry.restricted,
        }
    }
}

/// A post or page in a list: everything but the body (read the entry for it).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EntrySummary {
    id: Uuid,
    /// `post` or `page`.
    #[schema(example = "post")]
    kind: String,
    /// Language of the entry (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    #[schema(example = "Đường đến Đà Lạt")]
    title: String,
    #[schema(example = "duong-den-da-lat")]
    slug: String,
    /// Parent page (pages only); `null` at the top.
    parent_id: Option<Uuid>,
    /// Address of the draft: the slugs of the parent pages, then its own.
    #[schema(example = "/gioi-thieu/doi-ngu")]
    path: String,
    /// Short summary; empty when not set.
    excerpt: String,
    /// Words in the body.
    word_count: i32,
    /// Minutes to read the body, rounded up.
    reading_time_minutes: i32,
    /// `draft`, `published` or `archived`.
    #[schema(example = "draft")]
    status: String,
    /// Whether the draft has changes readers do not see yet.
    has_unpublished_changes: bool,
    /// First publication date; `null` when never published.
    published_at: Option<Timestamp>,
    /// The user who created it; `null` once that account is deleted.
    created_by: Option<Uuid>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Translation group: the entries with the same content in other languages share it.
    translation_group_id: Uuid,
    /// Unit of the organization tree (website) the entry belongs to; the tenant's root unit for content shared by
    /// the whole tenant.
    org_id: Uuid,
    /// Hidden from readers for legal reasons (`GET /restrictions?entry_id=…` tells why): its address answers `451`, and it
    /// cannot be published, deleted or transferred until every restriction is lifted.
    restricted: bool,
    /// Version of the entry: the `ETag` of the entry, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<EntryListing> for EntrySummary {
    fn from(entry: EntryListing) -> Self {
        EntrySummary {
            version: version(entry.updated_at),
            id: entry.id,
            kind: entry.kind,
            locale: entry.locale,
            title: entry.title,
            slug: entry.slug,
            parent_id: entry.parent_id,
            path: entry.path,
            excerpt: entry.excerpt,
            word_count: entry.word_count,
            reading_time_minutes: entry.reading_time_minutes,
            status: entry.status,
            has_unpublished_changes: entry.has_unpublished_changes,
            published_at: entry.published_at,
            created_by: entry.created_by,
            created_at: entry.created_at,
            updated_at: entry.updated_at,
            translation_group_id: entry.translation_group_id,
            org_id: entry.org_id,
            restricted: entry.restricted,
        }
    }
}

pub(crate) fn version(updated_at: Timestamp) -> String {
    autoxide_kernel::version::etag(updated_at).trim_matches('"').to_owned()
}

/// Thân bài đã lưu, đọc lại thành JSON. Thân bài chỉ được lưu sau khi qua `body::check`, nên không đọc được là dữ liệu
/// hỏng (sửa tay trong database): trả thân bài trống và ghi log, không làm hỏng cả response.
pub(crate) fn stored_body(entry: &Entry) -> Value {
    serde_json::from_str(&entry.body).unwrap_or_else(|error| {
        tracing::error!(entry_id = %entry.id, %error, "stored body of a content entry is not JSON");
        body::empty()
    })
}

/// Một mục kèm `ETag` = phiên bản của nó.
pub(crate) fn tagged(entry: Entry) -> Tagged<EntryResponse> {
    Tagged { version: entry.updated_at, data: entry.into() }
}

/// A new entry, saved as a draft.
// Service kiểm các trường (và báo mọi lỗi một lần), nên không có `#[validate]` ở đây: mỗi trường một chỗ kiểm.
// `max_items`: core giới hạn mỗi mảng JSON 1000 phần tử; thân bài cần tới `body::MAX_NODES` (bộ kiểm thân bài đếm
// và báo lỗi riêng).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[validate(max_items = 20_000)]
pub(crate) struct CreateEntryRequest {
    /// `post` or `page`.
    kind: Kind,
    /// Language code (BCP 47), e.g. `vi` or `en`, one of the languages enabled for the website. Omitted: the website's
    /// default language.
    #[schema(example = "vi")]
    locale: Option<String>,
    /// Title, 1 to 200 characters, no line breaks or invisible characters.
    #[schema(example = "Đường đến Đà Lạt")]
    title: String,
    /// Lower-case letters a-z and digits joined by `-`, at most 200 characters. Omitted: made from the title
    /// without accents (`Ha Noi mua thu` → `ha-noi-mua-thu`; Vietnamese marks are removed).
    slug: Option<String>,
    /// Parent page (pages only): a page in the same language, at most 5 levels deep in all. Omitted: at the top.
    parent_id: Option<Uuid>,
    /// Short summary, at most 1000 characters, no invisible characters.
    excerpt: Option<String>,
    /// The body: a ProseMirror / Tiptap JSON document, at most 512 KiB. Omitted or `null`: empty. Only these are accepted
    /// (anything else is refused, every problem reported at once with its place, e.g. `body.content[2].attrs.href`):
    /// nodes `paragraph`, `heading` (`level` 2–4), `bulletList`, `orderedList` (`start`, `type`), `listItem`,
    /// `blockquote`, `codeBlock` (`language`), `horizontalRule`, `hardBreak`, `table`, `tableRow`, `tableHeader` and
    /// `tableCell` (`colspan`, `rowspan`, `colwidth`), `image` (`fileId`: id of a file, lower-case with hyphens; `alt`,
    /// `caption`), `embed` (`url`: `https://www.youtube.com/embed/<id>`, `https://www.youtube-nocookie.com/embed/<id>`
    /// or `https://player.vimeo.com/video/<id>`), `text`; marks `bold`, `italic`,
    /// `underline`, `strike`, `code`, `link` (`href`: a path starting with `/`, a `#fragment`, or an `http:`, `https:`,
    /// `mailto:` or `tel:` address (no invisible characters, no `user@` before the host); `target` `_blank`; `rel`). At most 32 levels deep and 20000 nodes.
    #[schema(value_type = Option<Object>)]
    body: Option<Value>,
    /// Unit of the organization tree (website) of the new entry. Left out: the only unit where you may create entries
    /// (the tenant's root when you may everywhere); `org_required` when you work in several.
    org_id: Option<Uuid>,
}

impl From<CreateEntryRequest> for NewEntry {
    fn from(input: CreateEntryRequest) -> Self {
        NewEntry {
            kind: input.kind.into(),
            locale: input.locale,
            title: input.title,
            slug: input.slug,
            excerpt: input.excerpt,
            body: input.body,
            org_id: input.org_id,
        }
    }
}

/// Changes to an entry; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[validate(max_items = 20_000)]
pub(crate) struct UpdateEntryRequest {
    /// New title, 1 to 200 characters, no line breaks or invisible characters.
    title: Option<String>,
    /// New slug, same rules as on creation.
    slug: Option<String>,
    /// New summary, at most 1000 characters (empty string clears it).
    excerpt: Option<String>,
    /// New body, same rules as on creation; it replaces the whole body. Omitted or `null`: unchanged.
    #[schema(value_type = Option<Object>)]
    body: Option<Value>,
}

/// Filters of the list of entries.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct EntryListQuery {
    /// Only entries of this kind.
    #[param(inline)]
    kind: Option<Kind>,
    /// Only the direct subpages of this page.
    parent_id: Option<Uuid>,
    /// Search the title and excerpt: each word typed must be the start of a word there, in any order, ignoring case,
    /// diacritics and punctuation. The first 8 words count; text without a letter or digit finds nothing. At most 100
    /// characters.
    q: Option<String>,
    /// Only the entries of this unit of the organization tree (still within your scope of `content.read`).
    org_id: Option<Uuid>,
    /// `true`: only the entries of `org_id` (required) and the units below it that use a category, tag or author of a
    /// unit that is not above theirs, because a unit was moved in the organization tree. The website of their unit does
    /// not show those: choose others.
    lost_links: Option<bool>,
}

/// List posts and pages.
///
/// Requires `content.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/entries",
    permission = "content.read",
    params(EntryListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of entries, without their bodies.", body = Page<EntrySummary>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_entries(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<EntryListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<EntrySummary>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    let filter = EntryFilter {
        kind: filter.kind.map(EntryKind::from),
        parent_id: filter.parent_id,
        q: crate::search::query(filter.q.as_deref())?,
        org_id: filter.org_id,
        lost_links: filter.lost_links.unwrap_or(false),
    };
    let page = service.list_filtered(&tenant, &principal, &filter, &request).await?;
    Ok(page.map(EntrySummary::from))
}

/// Create a post or page as a draft.
///
/// Requires `content.write` or `content.write_own` (`content.write` to put a page under a parent). Retry safely with an `Idempotency-Key` header. An entry created by
/// an AI agent (API key of kind `agent`, OAuth client, service account…) is labelled `ai_generated`; see
/// `GET /entries/{id}/ai`.
#[endpoint(
    post,
    path = "/entries",
    permission = ["content.write", "content.write_own"],
    request_body = CreateEntryRequest,
    responses(
        (status = 201, description = "Created.", body = Data<EntryResponse>),
        (status = 400, description = "The language is not enabled for the website; code `content.locale_not_allowed`.", body = Problem),
        (status = 409, description = "Another entry of the same kind and language uses this slug; code `content.slug_taken`. The parent page is already 5 levels deep; code `content.tree_too_deep`.", body = Problem),
        (status = 422, description = "A value is invalid, or `parent_id` is not a page in the same language; see `errors`. At the top of the website a slug cannot be a language code; code `content.slug_is_locale`.", body = Problem),
    )
)]
async fn create_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateEntryRequest>,
) -> Result<Created<EntryResponse>, Error> {
    crate::scope::may_attempt_any(&principal, &[&CONTENT_WRITE, &CONTENT_WRITE_OWN])?;
    let entry = match input.parent_id {
        None => service.create(&tenant, &principal, input.into()).await?,
        Some(parent) => service.create_under(&tenant, &principal, input.into(), parent).await?,
    };
    Ok(Created::new(format!("/content/entries/{}", entry.id), entry.into()))
}

/// Get a post or page.
///
/// Requires `content.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/entries/{id}",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 200, description = "The entry.", body = Data<EntryResponse>, etag),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
    )
)]
async fn get_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<EntryResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Change a post or page.
///
/// Requires `content.write` (or `content.write_own` for an entry you created yourself) and the `If-Match` header (the
/// `ETag` you read, or `*`). A change made by an AI agent raises the AI label of the draft to `ai_generated`.
#[endpoint(
    patch,
    path = "/entries/{id}",
    permission = ["content.write", "content.write_own"],
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    request_body = UpdateEntryRequest,
    responses(
        (status = 200, description = "The entry after the change.", body = Data<EntryResponse>, etag),
        (status = 403, description = "Only `content.write_own`, and the entry was not created by you; code `permission_denied`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "Another entry of the same kind and language uses this slug; code `content.slug_taken`. A new slug would change the address of more than 1000 subpages; code `content.subtree_too_large` (`param.max`).", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`. Read it again and reapply.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`. At the top of the website a slug cannot be a language code; code `content.slug_is_locale`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateEntryRequest>,
) -> Result<Tagged<EntryResponse>, Error> {
    // Cổng đầu; service kiểm mục có phải của mình khi chỉ có `content.write_own`.
    crate::scope::may_attempt_any(&principal, &[&CONTENT_WRITE, &CONTENT_WRITE_OWN])?;
    let expected = if_match.required()?;
    let changes = EntryChanges {
        title: input.title,
        slug: input.slug,
        excerpt: input.excerpt,
        body: input.body,
    };
    Ok(tagged(service.update(&tenant, &principal, id, changes, expected).await?))
}

/// Delete a post or page for good.
///
/// Requires `content.delete` (or `content.delete_own` for an entry you created yourself that is not published) and the
/// `If-Match` header. It cannot be restored.
#[endpoint(
    delete,
    path = "/entries/{id}",
    permission = ["content.delete", "content.delete_own"],
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Only `content.delete_own`, and the entry was not created by you or is published; code `permission_denied`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "The page still has subpages; code `content.page_has_children`. The entry is hidden for legal reasons; code `content.entry_restricted`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    crate::scope::may_attempt_any(&principal, &[&CONTENT_DELETE, &CONTENT_DELETE_OWN])?;
    let expected = if_match.required()?;
    service.delete(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}
