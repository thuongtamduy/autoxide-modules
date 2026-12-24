//! Endpoint REST và tool MCP của phiên bản (revision). Handler / tool: lấy vào → kiểm permission → gọi một hàm service
//! → trả envelope; luật ở `revisions.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, Path, Query, Routes, Schema, State, Validate, endpoint};
use autoxide_kernel::mcp::{PageInput, Tool};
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
use crate::http::{EntryResponse, tagged};
use crate::permissions::{CONTENT_DELETE, CONTENT_READ, CONTENT_WRITE};
use crate::revisions::{Revision, RevisionListing, Revisions};
use crate::seo_http::SeoFields;
use crate::tools::expected_version;

pub(crate) fn routes(service: Arc<Revisions>) -> Routes {
    routes![list_revisions, save_revision, get_revision, restore_revision, delete_revision]
        .with_state(service)
}

/// A saved version of a post or page, without its body (get the revision for it).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RevisionSummary {
    id: Uuid,
    /// The entry this is a version of.
    entry_id: Uuid,
    /// Why it was saved: `created`, `published`, `unpublished`, `archived`, `restored` (copied back into the draft),
    /// `manual` (asked for) or `auto` (an edit, at most one every 10 minutes).
    #[schema(example = "published")]
    reason: String,
    #[schema(example = "Đường đến Đà Lạt")]
    title: String,
    #[schema(example = "duong-den-da-lat")]
    slug: String,
    excerpt: String,
    word_count: i32,
    reading_time_minutes: i32,
    /// For `restored`: the revision that was copied back.
    restored_from: Option<Uuid>,
    /// The user who saved it; `null` once that account is deleted. An `auto` revision keeps the state an edit was
    /// about to overwrite: it is saved by the user who made that edit, at the time of that edit.
    created_by: Option<Uuid>,
    created_at: Timestamp,
    /// AI label of the draft at that time: `none`, `ai_assisted` or `ai_generated`; `null` for a version saved before
    /// versions kept it.
    #[schema(example = "none")]
    ai_label: Option<String>,
}

impl From<RevisionListing> for RevisionSummary {
    fn from(row: RevisionListing) -> Self {
        RevisionSummary {
            id: row.id,
            entry_id: row.entry_id,
            reason: row.reason,
            title: row.title,
            slug: row.slug,
            excerpt: row.excerpt,
            word_count: row.word_count,
            reading_time_minutes: row.reading_time_minutes,
            restored_from: row.restored_from,
            created_by: row.created_by,
            created_at: row.created_at,
            ai_label: row.ai_label,
        }
    }
}

/// A saved version of a post or page: a copy of its title, slug, summary, body, SEO and AI label at one time. It does
/// not hold the parent page, categories, tags, authors or status, which take effect at once.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RevisionResponse {
    id: Uuid,
    entry_id: Uuid,
    /// Why it was saved: `created`, `published`, `unpublished`, `archived`, `restored`, `manual` or `auto`.
    #[schema(example = "published")]
    reason: String,
    title: String,
    slug: String,
    excerpt: String,
    /// The body as it was: a ProseMirror / Tiptap JSON document. Render every string in it as text, never as HTML.
    #[schema(value_type = Object)]
    body: Value,
    word_count: i32,
    reading_time_minutes: i32,
    /// The draft SEO fields and images as they were; `null` for a version saved before versions kept them (restoring it
    /// leaves the SEO as it is). An image may have been deleted since.
    seo: Option<SeoFields>,
    /// AI label of the draft at that time: `none`, `ai_assisted` or `ai_generated`; `null` for a version saved before
    /// versions kept it (restoring it leaves the label as it is).
    #[schema(example = "none")]
    ai_label: Option<String>,
    restored_from: Option<Uuid>,
    created_by: Option<Uuid>,
    created_at: Timestamp,
}

impl From<Revision> for RevisionResponse {
    fn from(row: Revision) -> Self {
        // Thân bài chỉ được lưu sau khi qua `body::check`: không đọc được là dữ liệu hỏng — trả thân trống, ghi log.
        let body = serde_json::from_str(&row.body).unwrap_or_else(|error| {
            tracing::error!(revision_id = %row.id, %error, "stored body of a content revision is not JSON");
            body::empty()
        });
        let seo = row.seo().unwrap_or_else(|error| {
            tracing::error!(revision_id = %row.id, %error, "stored SEO of a content revision is not readable");
            None
        });
        RevisionResponse {
            id: row.id,
            entry_id: row.entry_id,
            reason: row.reason,
            title: row.title,
            slug: row.slug,
            excerpt: row.excerpt,
            body,
            word_count: row.word_count,
            reading_time_minutes: row.reading_time_minutes,
            seo: seo.map(SeoFields::from),
            ai_label: row.ai_label,
            restored_from: row.restored_from,
            created_by: row.created_by,
            created_at: row.created_at,
        }
    }
}

/// List the saved versions of a post or page.
///
/// Requires `content.read`. Newest first unless `order=asc`; without their bodies.
#[endpoint(
    get,
    path = "/entries/{id}/revisions",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the entry."), PageQuery),
    responses(
        (status = 200, description = "One page of revisions, without their bodies.", body = Page<RevisionSummary>),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_revisions(
    State(service): State<Arc<Revisions>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<RevisionSummary>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list_revisions(&tenant, &principal, id, &request).await?.map(RevisionSummary::from))
}

/// Save the current state of a post or page as a revision.
///
/// Requires `content.write`. The entry does not change. Revisions are also saved on creation, publish, take-down,
/// archive, restore, and on an edit when the newest one is more than 10 minutes old.
#[endpoint(
    post,
    path = "/entries/{id}/revisions",
    permission = "content.write",
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 201, description = "Saved.", body = Data<RevisionResponse>),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
    )
)]
async fn save_revision(
    State(service): State<Arc<Revisions>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Created<RevisionResponse>, Error> {
    principal.may_attempt(&CONTENT_WRITE)?;
    let revision = service.save_revision(&tenant, &principal, id).await?;
    let location = format!("/content/entries/{id}/revisions/{}", revision.id);
    Ok(Created::new(location, revision.into()))
}

/// Get a saved version of a post or page, with its body, SEO and AI label.
///
/// Requires `content.read`.
#[endpoint(
    get,
    path = "/entries/{id}/revisions/{revision_id}",
    permission = "content.read",
    params(
        ("id" = Uuid, Path, description = "Id of the entry."),
        ("revision_id" = Uuid, Path, description = "Id of the revision."),
    ),
    responses(
        (status = 200, description = "The revision.", body = Data<RevisionResponse>),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`. The entry has no such revision; code `content.revision_not_found`.", body = Problem),
    )
)]
async fn get_revision(
    State(service): State<Arc<Revisions>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, revision_id)): Path<(Uuid, Uuid)>,
) -> Result<Data<RevisionResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(Data { data: service.get_revision(&tenant, &principal, id, revision_id).await?.into() })
}

/// Copy a saved version back into the draft.
///
/// Requires `content.write` and the `If-Match` header (the `ETag` of the entry). Replaces the title, slug, summary and
/// body of the draft, as an edit would, and the draft SEO fields and images as `PUT …/seo` would (a revision saved
/// before versions kept SEO leaves the SEO as it is); it does not publish (a published entry keeps showing its
/// published version until published again). All or nothing: on any error (e.g. `422` because an image of the revision
/// was deleted since) the entry stays as it was.
///
/// The AI label of the draft goes back to the label of the revision, by the rules of `PUT …/ai`: anyone restoring may
/// raise it, only a person with `content.publish` lowers it (otherwise the higher label stays), and a restore by an AI
/// agent gives `ai_generated`. A revision saved before versions kept the label (`ai_label` is `null`) leaves the label
/// as it is: check it after the restore.
///
/// Saves a `restored` revision. Sends `content.entry_updated`, and `content.entry_seo_changed` /
/// `content.entry_ai_label_changed` when they change.
#[endpoint(
    post,
    path = "/entries/{id}/revisions/{revision_id}/restore",
    permission = "content.write",
    params(
        ("id" = Uuid, Path, description = "Id of the entry."),
        ("revision_id" = Uuid, Path, description = "Id of the revision to copy back."),
        ("If-Match" = String, Header, description = "The `ETag` of the entry you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`."),
    ),
    responses(
        (status = 200, description = "The entry after the restore.", body = Data<EntryResponse>, etag),
        (status = 401, description = "The restore lowers the AI label and this tenant asks to confirm it is you before using `content.publish`; code `step_up_required`. Nothing changed.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`. The entry has no such revision; code `content.revision_not_found`.", body = Problem),
        (status = 409, description = "Another entry of the same kind and language now uses the revision's slug; code `content.slug_taken`. The revision's slug would change the address of more than 1000 subpages; code `content.subtree_too_large` (`param.max`).", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The revision no longer passes today's checks (e.g. of the body, or an image was deleted); see `errors`. At the top of the website a slug cannot be a language code; code `content.slug_is_locale`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn restore_revision(
    State(service): State<Arc<Revisions>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, revision_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
) -> Result<Tagged<EntryResponse>, Error> {
    principal.may_attempt(&CONTENT_WRITE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.restore(&tenant, &principal, id, revision_id, expected).await?))
}

/// Delete a saved version of a post or page for good.
///
/// Requires `content.delete`. For content that must not stay in the history (e.g. removed from the entry on request);
/// the entry itself does not change. It cannot be undone. Sends `content.revision_deleted`, without the deleted content.
#[endpoint(
    delete,
    path = "/entries/{id}/revisions/{revision_id}",
    permission = "content.delete",
    params(
        ("id" = Uuid, Path, description = "Id of the entry."),
        ("revision_id" = Uuid, Path, description = "Id of the revision."),
    ),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`. The entry has no such revision; code `content.revision_not_found`.", body = Problem),
    )
)]
async fn delete_revision(
    State(service): State<Arc<Revisions>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, revision_id)): Path<(Uuid, Uuid)>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CONTENT_DELETE)?;
    service.delete_revision(&tenant, &principal, id, revision_id).await?;
    Ok(NoContent)
}

// ---- tool MCP ----------------------------------------------------------------------------------------------------

/// The revisions of an entry, one page at a time.
// Đầu vào tool không lồng kiểu schema khác (client MCP không hiểu `$ref`): các trường phân trang chép phẳng.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListRevisionsInput {
    /// Id of the entry.
    id: Uuid,
    /// Maximum number of revisions to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
}

/// A revision of an entry.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RevisionId {
    /// Id of the entry.
    pub(crate) id: Uuid,
    /// Id of the revision.
    pub(crate) revision_id: Uuid,
}

/// A revision to copy back into the draft of its entry, at the version of the entry you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestoreRevisionInput {
    /// Id of the entry.
    id: Uuid,
    /// Id of the revision to copy back.
    revision_id: Uuid,
    /// The `version` of the entry you read (`get_entry`), or `*`. If someone changed the entry since, the error is
    /// `precondition_failed`.
    version: String,
}

pub(crate) fn tools(service: &Arc<Revisions>) -> Vec<Tool> {
    let (list, get, restore) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_revisions",
            "List the saved versions (revisions) of a post or page without their bodies, newest first; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListRevisionsInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let found = service.list_revisions(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<RevisionSummary>, Error>(found.map(RevisionSummary::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "get_revision",
            "Get one saved version (revision) of a post or page, with its title, slug, summary, body, SEO and AI label.",
            move |tenant: TenantContext, principal: Principal, input: RevisionId| {
                let service = get.clone();
                async move {
                    let revision = service.get_revision(&tenant, &principal, input.id, input.revision_id).await?;
                    Ok::<_, Error>(RevisionResponse::from(revision))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "restore_revision",
            "Copy a saved version (revision) back into the draft of its post or page: title, slug, summary, body and \
             SEO, all or nothing. It does not publish, and labels the draft `ai_generated`. Send the `version` of the entry you read (`precondition_failed` if someone changed \
             it since). Returns the entry with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: RestoreRevisionInput| {
                let service = restore.clone();
                // Qua MCP là một AI agent (nhãn AI, không tính là người duyệt; `ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let entry = service
                        .restore(&tenant, &principal, input.id, input.revision_id, expected)
                        .await?;
                    Ok::<_, Error>(EntryResponse::from(entry))
                }
            },
        )
        .requires(CONTENT_WRITE),
    ]
}
