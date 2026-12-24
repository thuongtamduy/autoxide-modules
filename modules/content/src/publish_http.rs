//! Endpoint REST đổi trạng thái mục: đăng, gỡ, lưu trữ, khôi phục khỏi lưu trữ. Handler: lấy vào → kiểm permission →
//! gọi service → trả envelope; luật ở `publish.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use uuid::Uuid;

use crate::http::{EntryResponse, tagged};
use crate::publish::Action;
use crate::service::EntryService;

pub(crate) fn routes(service: Arc<EntryService>) -> Routes {
    routes![publish_entry, unpublish_entry, archive_entry, unarchive_entry].with_state(service)
}

/// Kiểm quyền, đọc `If-Match`, gọi service: bốn handler giống nhau trừ việc.
async fn change(
    service: &EntryService,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    if_match: IfMatch,
    action: Action,
) -> Result<Tagged<EntryResponse>, Error> {
    // Cổng đầu; service kiểm mục có phải của mình khi chỉ có `content.publish_own`.
    crate::scope::may_attempt_any(principal, &crate::publish_own::EITHER)?;
    let expected = if_match.required()?;
    Ok(tagged(service.change_status(tenant, principal, id, action, expected).await?))
}

/// Publish a post or page.
///
/// Requires `content.publish` (or `content.publish_own` for an entry you created yourself) and the `If-Match` header. Copies the current draft to the published version readers
/// see (first time, or again after edits), also from `archived`. A subpage can be published only once its parent page
/// is; its address is made from the published slugs of its parent pages. The publication date (`published_at`) is the first
/// time it was published. When the address changes, a `canonical_url` that named the former address follows it. Every image of the draft (in its body, its sharing and featured pictures) must be a public
/// file (`PUT /api/v1/files/{id}/public`), so that readers can see it; you need no permission on the files themselves.
/// Sends `content.entry_published`.
#[endpoint(
    post,
    path = "/entries/{id}/publish",
    permission = ["content.publish", "content.publish_own"],
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    responses(
        (status = 200, description = "The entry after publishing: `status` is `published`.", body = Data<EntryResponse>, etag),
        (status = 403, description = "Only `content.publish_own`, and the entry was not created by you (code `permission_denied`), or its new slug would change the address of published subpages (code `content.publish_own_moves_subpages`), or it is a page at the address of a published post, which it would hide (code `content.publish_own_hides_post`).", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "Another published entry of the same kind and language uses this slug; code `content.slug_taken`. The parent page is not published; code `content.parent_not_published`. An editor made a redirect from the new address of the entry or of one of its subpages; code `content.path_has_redirect` (`param.path`). Some images are not public files; code `content.image_not_public` (`param.ids`). Another website of the tenant has a redirect at the new address (code `content.path_reserved`) or at the one it leaves (code `content.old_path_reserved`). The new address of a page would change that of more than 1000 published subpages, or more than 4000 redirects from their former addresses (code `content.subtree_too_large`, `param.max`). The entry is labelled `ai_generated` and you are not a person with `content.publish`; code `content.ai_review_required`. The entry is hidden for legal reasons; code `content.entry_restricted`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn publish_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<EntryResponse>, Error> {
    change(&service, &tenant, &principal, id, if_match, Action::Publish).await
}

/// Take a published post or page down.
///
/// Requires `content.publish` (or `content.publish_own` for an entry you created yourself) and the `If-Match` header. Readers no longer see it; it is a draft again and can be
/// published again. Its pictures stay public at their own addresses: archive the entry to close them too. Sends
/// `content.entry_unpublished`.
#[endpoint(
    post,
    path = "/entries/{id}/unpublish",
    permission = ["content.publish", "content.publish_own"],
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    responses(
        (status = 200, description = "The entry after taking it down: `status` is `draft`.", body = Data<EntryResponse>, etag),
        (status = 403, description = "Only `content.publish_own`, and the entry was not created by you; code `permission_denied`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "The entry is not published; code `content.not_published`. The page has published subpages; code `content.page_has_published_children`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn unpublish_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<EntryResponse>, Error> {
    change(&service, &tenant, &principal, id, if_match, Action::Unpublish).await
}

/// Archive a post or page.
///
/// Requires `content.publish` (or `content.publish_own` for an entry you created yourself) and the `If-Match` header. Takes it down for good (a published entry is taken down
/// first); unarchive it, or publish it, to bring it back. Its pictures stop being public at their own addresses until then,
/// except those another entry or record shows. Sends `content.entry_archived`.
#[endpoint(
    post,
    path = "/entries/{id}/archive",
    permission = ["content.publish", "content.publish_own"],
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    responses(
        (status = 200, description = "The entry after archiving: `status` is `archived`.", body = Data<EntryResponse>, etag),
        (status = 403, description = "Only `content.publish_own`, and the entry was not created by you; code `permission_denied`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "The entry is already archived; code `content.already_archived`. The page has published subpages; code `content.page_has_published_children`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn archive_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<EntryResponse>, Error> {
    change(&service, &tenant, &principal, id, if_match, Action::Archive).await
}

/// Bring an archived post or page back as a draft.
///
/// Requires `content.publish` (or `content.publish_own` for an entry you created yourself) and the `If-Match` header. It is not published; publish it when ready. Sends
/// `content.entry_unarchived`. Its pictures are as public again as they were.
#[endpoint(
    post,
    path = "/entries/{id}/unarchive",
    permission = ["content.publish", "content.publish_own"],
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    responses(
        (status = 200, description = "The entry after unarchiving: `status` is `draft`.", body = Data<EntryResponse>, etag),
        (status = 403, description = "Only `content.publish_own`, and the entry was not created by you; code `permission_denied`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "The entry is not archived; code `content.not_archived`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn unarchive_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<EntryResponse>, Error> {
    change(&service, &tenant, &principal, id, if_match, Action::Unarchive).await
}
