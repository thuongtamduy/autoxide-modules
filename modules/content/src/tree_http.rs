//! Endpoint REST chuyển trang trong cây. Handler: lấy vào → kiểm permission → gọi service → trả envelope; luật ở
//! `tree.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::Deserialize;
use uuid::Uuid;

use crate::http::{EntryResponse, tagged};
use crate::permissions::CONTENT_WRITE;
use crate::service::EntryService;

pub(crate) fn routes(service: Arc<EntryService>) -> Routes {
    routes![move_entry].with_state(service)
}

/// Where to move a page.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveEntryRequest {
    /// The new parent page: a page in the same language. `null` or omitted: the top.
    parent_id: Option<Uuid>,
}

/// Move a page under another parent page, or to the top.
///
/// Requires `content.write` and the `If-Match` header; moving a published page also requires `content.publish`, and
/// its new parent must be published. It takes effect at once, for the draft and the published version, and for every
/// subpage (at most 1000): their `path` changes with it, and so does a `canonical_url` that named the former address. Pages are at most 5 levels deep. Sends `content.entry_moved`, and
/// `content.published_paths_changed` when published addresses changed.
#[endpoint(
    post,
    path = "/entries/{id}/move",
    permission = "content.write",
    params(("id" = Uuid, Path, description = "Id of the page."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the page since: `412`.")),
    request_body = MoveEntryRequest,
    responses(
        (status = 200, description = "The page after the move.", body = Data<EntryResponse>, etag),
        (status = 403, description = "The page is published and you lack `content.publish`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "The new parent is the page itself or one of its subpages (`content.tree_cycle`), the tree would be deeper than 5 levels (`content.tree_too_deep`), more than 1000 subpages, or more than 4000 redirects from their former addresses, would change (`content.subtree_too_large`, `param.max`), the page is published and the new parent is not (`content.parent_not_published`), or an editor made a redirect from a new address of the page or one of its subpages (`content.path_has_redirect`, `param.path`). Another website of the tenant has a redirect at the new address (code `content.path_reserved`) or at the one it leaves (code `content.old_path_reserved`).", body = Problem),
        (status = 412, description = "The page changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The entry is a post, or `parent_id` is not a page in the same language; see `errors`. At the top of the website a slug cannot be a language code; code `content.slug_is_locale`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn move_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<MoveEntryRequest>,
) -> Result<Tagged<EntryResponse>, Error> {
    principal.may_attempt(&CONTENT_WRITE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.move_page(&tenant, &principal, id, input.parent_id, expected).await?))
}
