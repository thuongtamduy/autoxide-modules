//! Endpoint REST và tool MCP chuyển mục sang nút tổ chức khác. Lấy vào → kiểm permission → gọi service → trả envelope;
//! luật ở `transfer.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::Deserialize;
use uuid::Uuid;

use crate::http::{EntryResponse, tagged};
use crate::permissions::CONTENT_WRITE;
use crate::service::EntryService;
use crate::tools::expected_version;

pub(crate) fn routes(service: Arc<EntryService>) -> Routes {
    routes![transfer_entry].with_state(service)
}

/// Where to transfer an entry.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransferEntryRequest {
    /// The unit of the organization tree (website) to move the entry to; the tenant's root unit makes it shared by the
    /// whole tenant.
    org_id: Uuid,
}

/// Transfer a post or page to another unit (website).
///
/// Requires `content.write` in both units, plus `content.publish` in both when something that moves is published, and
/// the `If-Match` header. Its translations and, for a page, its subpages (with their translations) move with it, at
/// most 200 entries: read their `version` again. Addresses do not change. A published entry disappears at once from the
/// website of the old unit (unless the new unit is above it) and shows on that of the new one; its automatic redirects
/// move with it. To lead readers of the old website to the new one, make a redirect there; while it exists, a page (not
/// a post) that is taken down cannot be published again at that address (`content.path_reserved`). A `canonical_url`
/// that names the old website's address stays: change it, or the new sitemap leaves the entry out. A page under a parent page
/// must be moved to the top first. Sends `content.entry_transferred` for each entry. Already in that unit: nothing
/// changes.
#[endpoint(
    post,
    path = "/entries/{id}/transfer",
    permission = "content.write",
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    request_body = TransferEntryRequest,
    responses(
        (status = 200, description = "The entry after the transfer.", body = Data<EntryResponse>, etag),
        (status = 403, description = "You may read the entry but lack `content.write` (or `content.publish` when something that moves is published) in its unit or in the new one, or there is no such unit; code `permission_denied` or `org_out_of_scope`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "A page that moves is under a page that stays (`content.transfer_has_parent`), an entry is hidden for legal reasons (`content.entry_restricted`), a schedule is waiting (`content.transfer_has_schedule`), the new unit cannot use a category, tag or author of the entries (`content.transfer_links_not_visible`), more than 200 entries would move (`content.transfer_too_large`), an editor made a redirect from a published address on the new website (`content.path_has_redirect`, or `content.path_reserved` when you may not see it), an address of the entries would show there instead of an entry hidden for legal reasons (`content.restricted_address_used`), or an AI agent moves a published version labelled `ai_generated` (`content.ai_review_required`).", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "`org_id` is missing or invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn transfer_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<TransferEntryRequest>,
) -> Result<Tagged<EntryResponse>, Error> {
    principal.may_attempt(&CONTENT_WRITE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.transfer(&tenant, &principal, id, input.org_id, expected).await?))
}

/// Where to transfer an entry, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransferEntryInput {
    /// Id of the entry.
    id: Uuid,
    /// The `version` of the entry you read (`get_entry`), or `*`. If someone changed the entry since, the error is
    /// `precondition_failed`.
    version: String,
    /// The unit of the organization tree (website) to move it to.
    org_id: Uuid,
}

pub(crate) fn tools(service: &Arc<EntryService>) -> Vec<Tool> {
    let service = service.clone();
    vec![
        Tool::new(
            "transfer_entry",
            "Move a post or page to another unit of the organization tree (website), together with its translations and \
             subpages. Needs `content.write` in both units, and `content.publish` in both when something that moves is \
             published: it then leaves the old website and shows on the new one at once, at the same address. Refused \
             while a schedule is waiting, or when the new unit cannot use its categories, tags or authors. A published \
             version labelled `ai_generated` can only be moved by a person (`content.ai_review_required`). An absolute \
             `canonical_url` naming the old website stays: change it afterwards. Send the \
             `version` you read. Returns the entry with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: TransferEntryInput| {
                let service = service.clone();
                async move {
                    let expected = expected_version(&input.version)?;
                    let entry = service
                        .transfer(&tenant, &principal, input.id, input.org_id, expected)
                        .await?;
                    Ok::<_, Error>(EntryResponse::from(entry))
                }
            },
        )
        .idempotent()
        .requires(CONTENT_WRITE),
    ]
}
