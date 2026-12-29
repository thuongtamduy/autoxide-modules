//! Tool MCP cho AI agent: đọc, tạo nháp, sửa, đăng / gỡ / lưu trữ / khôi phục, xoá bài. Mỗi tool có kiểu đầu vào
//! (kiểm như thân REST), permission của endpoint REST tương ứng, và thân là MỘT lần gọi service — tool không làm được
//! gì REST cùng permission không làm được. Core đặt tên `content.<tool>`. Tool ghi có `version` (tương đương
//! `If-Match` của REST) — bắt buộc, thiếu là lỗi đầu vào; phiên bản cũ: `precondition_failed` như 412.
//! Chuyên mục / tác giả của bài ở `tools_links.rs`, hồ sơ tác giả ở `tools_authors.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::http::{EntryResponse, EntrySummary};
use crate::permissions::{
    CONTENT_DELETE, CONTENT_DELETE_OWN, CONTENT_PUBLISH, CONTENT_PUBLISH_OWN, CONTENT_READ,
    CONTENT_WRITE, CONTENT_WRITE_OWN,
};
use crate::publish::Action;
use crate::service::{EntryChanges, EntryFilter, EntryKind, EntryService, NewEntry};

/// An entry to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EntryId {
    /// Id of the entry.
    pub(crate) id: Uuid,
}

/// An entry to act on, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EntryVersion {
    /// Id of the entry.
    id: Uuid,
    /// The `version` of the entry you read (`get_entry`), or `*` to act whatever its version. If someone changed
    /// the entry since, the error is `precondition_failed`.
    version: String,
}

/// A new post or page, saved as a draft.
// Như REST: service kiểm các trường (báo mọi lỗi một lần); thân bài cần mảng tới 20000 phần tử.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[validate(max_items = 20_000)]
pub(crate) struct CreateDraftInput {
    /// `post` (dated, listed in feeds) or `page` (a standing part of the site).
    kind: String,
    /// Language code (BCP 47), one of the languages enabled for the website. Omitted: the default language.
    locale: Option<String>,
    /// Title, 1 to 200 characters, no line breaks or invisible characters.
    title: String,
    /// Lower-case letters a-z and digits joined by `-`, at most 200 characters. Omitted: made from the title.
    slug: Option<String>,
    /// Short summary, at most 1000 characters, no invisible characters.
    excerpt: Option<String>,
    /// The body: a ProseMirror / Tiptap JSON document (`{"type": "doc", "content": [...]}`), at most 512 KiB, with
    /// the nodes and marks the REST API accepts (`POST /api/v1/content/entries`). Omitted: empty.
    #[schema(value_type = Option<Object>)]
    body: Option<Value>,
    /// Pages only: id of the parent page to create this page under (a page in the same language, at most 5 levels
    /// deep). Omitted: a top-level page.
    parent_id: Option<Uuid>,
    /// Unit of the organization tree (website) of the entry. Omitted: the only unit where you may create entries;
    /// `org_required` when you work in several.
    org_id: Option<Uuid>,
}

/// Where to move a page, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveEntryInput {
    /// Id of the page.
    id: Uuid,
    /// The `version` of the page you read (`get_entry`), or `*`. If someone changed the page since, the error is
    /// `precondition_failed`.
    version: String,
    /// The new parent page (a page in the same language). Omitted: move the page to the top.
    parent_id: Option<Uuid>,
}

/// Changes to an entry; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[validate(max_items = 20_000)]
pub(crate) struct UpdateEntryInput {
    /// Id of the entry.
    id: Uuid,
    /// The `version` of the entry you read (`get_entry`), or `*`. If someone changed the entry since, the error is
    /// `precondition_failed`: read it again and reapply.
    version: String,
    /// New title, 1 to 200 characters, no line breaks or invisible characters.
    title: Option<String>,
    /// New slug, same rules as on creation.
    slug: Option<String>,
    /// New summary, at most 1000 characters (empty string clears it).
    excerpt: Option<String>,
    /// New body, same rules as on creation; it replaces the whole body.
    #[schema(value_type = Option<Object>)]
    body: Option<Value>,
}

/// Đầu vào tool không được lồng kiểu schema khác (client MCP không hiểu `$ref`), nên loại là chuỗi thường, tự kiểm
/// như REST kiểm enum.
pub(crate) fn entry_kind(kind: &str) -> Result<EntryKind, Error> {
    match kind {
        "post" => Ok(EntryKind::Post),
        "page" => Ok(EntryKind::Page),
        _ => Err(Error::validation(vec![FieldError::new(
            "kind",
            "invalid",
            "must be `post` or `page`",
        )])),
    }
}

/// `version` của tool ghi thành phiên bản mong đợi, cùng cách đọc như `If-Match` của REST (có / không ngoặc kép, `*`).
/// Chuỗi rỗng là lỗi đầu vào: để agent không nhận `precondition_failed` ("đã có người sửa") gây hiểu nhầm.
pub(crate) fn expected_version(version: &str) -> Result<Option<Timestamp>, Error> {
    if version.trim().is_empty() {
        return Err(Error::validation(vec![FieldError::new(
            "version",
            "required",
            "must be the `version` you read, or `*`",
        )]));
    }
    IfMatch::from_value(version).expected()
}

/// Tool đổi trạng thái: bốn tool giống nhau trừ việc, cùng service và permission với REST (`publish_http.rs`).
fn status_tool(
    service: &Arc<EntryService>,
    name: &'static str,
    description: &'static str,
    action: Action,
) -> Tool {
    let service = service.clone();
    Tool::new(
        name,
        description,
        move |tenant: TenantContext, principal: Principal, input: EntryVersion| {
            let service = service.clone();
            // Qua MCP là một AI agent: đăng mục `ai_generated` không tính là người duyệt (`ai_label.rs`).
            async move {
                // Cùng kiểm phiên bản như `If-Match` của REST, cùng lỗi 412.
                let expected = expected_version(&input.version)?;
                let entry =
                    service.change_status(&tenant, &principal, input.id, action, expected).await?;
                Ok::<_, Error>(EntryResponse::from(entry))
            }
        },
    )
    .requires(CONTENT_PUBLISH)
    .or_requires(CONTENT_PUBLISH_OWN)
}

/// The list of entries (tool): paging as in every list, plus a search.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListEntriesInput {
    /// Search the title and excerpt: each word typed must be the start of a word there, in any order, ignoring case,
    /// diacritics and punctuation. The first 8 words count; text without a letter or digit finds nothing. At most 100
    /// characters.
    q: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
    /// Only the entries of this unit of the organization tree (still within your scope of `content.read`).
    org_id: Option<Uuid>,
    /// `true`: only the entries of `org_id` (required) and the units below it that use a category, tag or author of a
    /// unit that is not above theirs, because a unit was moved in the organization tree. The website of their unit does
    /// not show those: choose others.
    lost_links: Option<bool>,
}

pub(crate) fn all(service: &Arc<EntryService>) -> Vec<Tool> {
    // Mỗi tool giữ một `Arc` riêng tới service (sao `Arc` chỉ tăng bộ đếm).
    let (list, get, create, update, delete, relocate) = (
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
    );
    vec![
        Tool::new(
            "list_entries",
            "List posts and pages without their bodies, newest first; follow `pagination.next_cursor` for more. \
             `q` searches the title and excerpt, ignoring case and Vietnamese diacritics.",
            move |tenant: TenantContext, principal: Principal, input: ListEntriesInput| {
                let service = list.clone();
                async move {
                    let filter = EntryFilter {
                        q: crate::search::query(input.q.as_deref())?,
                        org_id: input.org_id,
                        lost_links: input.lost_links.unwrap_or(false),
                        ..EntryFilter::default()
                    };
                    let request = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let page = service.list_filtered(&tenant, &principal, &filter, &request).await?;
                    Ok::<Page<EntrySummary>, Error>(page.map(EntrySummary::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "get_entry",
            "Get one post or page by id, with its body (ProseMirror / Tiptap JSON) and `version`.",
            move |tenant: TenantContext, principal: Principal, input: EntryId| {
                let service = get.clone();
                async move { Ok::<_, Error>(EntryResponse::from(service.get(&tenant, &principal, input.id).await?)) }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "create_draft",
            "Create a post or page as a draft; readers do not see it until it is published. A slug used by another \
             entry of the same kind and language: `content.slug_taken`. A page can be made under a parent page with \
             `parent_id` (`content.tree_too_deep` past 5 levels). Returns the entry with its `version`.",
            move |tenant: TenantContext, principal: Principal, input: CreateDraftInput| {
                let service = create.clone();
                // Mục tạo qua MCP mang nhãn `ai_generated` (`ai_label.rs`).
                async move {
                    let parent = input.parent_id;
                    let new = NewEntry {
                        kind: entry_kind(&input.kind)?,
                        locale: input.locale,
                        title: input.title,
                        slug: input.slug,
                        excerpt: input.excerpt,
                        body: input.body,
                        org_id: input.org_id,
                    };
                    // Cùng nhánh như REST (`create_entry`): có cha thì qua `create_under`.
                    let entry = match parent {
                        None => service.create(&tenant, &principal, new).await?,
                        Some(parent) => service.create_under(&tenant, &principal, new, parent).await?,
                    };
                    Ok::<_, Error>(EntryResponse::from(entry))
                }
            },
        )
        .requires(CONTENT_WRITE)
        .or_requires(CONTENT_WRITE_OWN),
        Tool::new(
            "update_entry",
            "Change the draft of a post or page (title, slug, summary, body); a published entry keeps showing its \
             published version until `publish` is called again. Send the `version` you read so that you do not \
             overwrite a change someone else made (`precondition_failed`). Returns the entry with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: UpdateEntryInput| {
                let service = update.clone();
                async move {
                    let expected = expected_version(&input.version)?;
                    let changes = EntryChanges {
                        title: input.title,
                        slug: input.slug,
                        excerpt: input.excerpt,
                        body: input.body,
                    };
                    let entry = service.update(&tenant, &principal, input.id, changes, expected).await?;
                    Ok::<_, Error>(EntryResponse::from(entry))
                }
            },
        )
        .requires(CONTENT_WRITE)
        .or_requires(CONTENT_WRITE_OWN),
        Tool::new(
            "move_entry",
            "Move a page under another parent page, or to the top (omit `parent_id`). Pages only, at most 5 levels \
             deep. It takes effect at once for the page and all its subpages, whose addresses change with it; a \
             published page leaves automatic redirects from its old addresses, and moving it needs `content.publish` \
             and a published parent. Send the `version` you read. Returns the page with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: MoveEntryInput| {
                let service = relocate.clone();
                async move {
                    let expected = expected_version(&input.version)?;
                    let entry = service
                        .move_page(&tenant, &principal, input.id, input.parent_id, expected)
                        .await?;
                    Ok::<_, Error>(EntryResponse::from(entry))
                }
            },
        )
        .idempotent()
        .requires(CONTENT_WRITE),
        status_tool(
            service,
            "publish",
            "Publish a post or page: readers see its current draft (first time, or again after edits), also from \
             `archived`. Send the `version` you read. Returns the entry: `status` is `published`. An address where \
             an editor made a redirect cannot be published to (`content.path_has_redirect`), and every image of the \
             draft must be a public file first (`content.image_not_public`). An entry labelled `ai_generated` is \
             published by a person with `content.publish`: `content.ai_review_required`, then use `request_review`.",
            Action::Publish,
        ),
        status_tool(
            service,
            "unpublish",
            "Take a published post or page down: readers no longer see it; it is a draft again \
             (`content.not_published` when it is not published). Send the `version` you read.",
            Action::Unpublish,
        ),
        status_tool(
            service,
            "archive",
            "Archive a post or page (a published one is taken down first); `unarchive` or `publish` brings it back \
             (`content.already_archived` when it already is). Send the `version` you read.",
            Action::Archive,
        ),
        status_tool(
            service,
            "unarchive",
            "Bring an archived post or page back as a draft; it is not published (`content.not_archived` when it is \
             not archived). Send the `version` you read.",
            Action::Unarchive,
        ),
        Tool::new(
            "delete_entry",
            "Delete a post or page for good, its published version included; it cannot be restored. Send the \
             `version` you read, or `*`.",
            move |tenant: TenantContext, principal: Principal, input: EntryVersion| {
                let service = delete.clone();
                async move {
                    let expected = expected_version(&input.version)?;
                    service.delete(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(CONTENT_DELETE)
        .or_requires(CONTENT_DELETE_OWN),
    ]
}
