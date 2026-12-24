//! Tool MCP lưu / xoá phiên bản, link xem trước, và sổ lệnh ẩn vì lý do pháp lý: cùng service, permission và dấu chờ duyệt với REST
//! (`revisions_http.rs`, `preview_http.rs`, `restrictions_http.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, Tool};
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::ai_label::via_tool;
use crate::permissions::{
    CONTENT_DELETE, CONTENT_READ, CONTENT_RESTRICTIONS_LIFT, CONTENT_RESTRICTIONS_MANAGE,
    CONTENT_WRITE,
};
use crate::preview::PreviewService;
use crate::preview_http::PreviewTokenResponse;
use crate::restrictions_http::{RestrictionDetailResponse, RestrictionResponse};
use crate::revisions::Revisions;
use crate::revisions_http::{RevisionId, RevisionResponse};
use crate::service::EntryService;
use crate::tools::EntryId;

/// A legal restriction.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestrictionId {
    /// Id of the restriction.
    id: Uuid,
}

/// A lifted restriction whose kept content is erased.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EraseContentInput {
    /// Id of the restriction.
    id: Uuid,
    /// Why the content is erased before its time, 1 to 1000 characters.
    erase_reason: String,
}

pub(crate) fn revisions(service: &Arc<Revisions>) -> Vec<Tool> {
    let (save, delete) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "save_revision",
            "Save the current draft of a post or page as a version (revision) to come back to with `restore_revision`. The \
             entry does not change.",
            move |tenant: TenantContext, principal: Principal, input: EntryId| {
                let service = save.clone();
                let principal = via_tool(principal);
                async move {
                    let revision = service.save_revision(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(RevisionResponse::from(revision))
                }
            },
        )
        .requires(CONTENT_WRITE),
        Tool::new(
            "delete_revision",
            "Delete a saved version (revision) of a post or page for good, for content that must not stay in the history. The \
             entry itself does not change. It cannot be undone.",
            move |tenant: TenantContext, principal: Principal, input: RevisionId| {
                let service = delete.clone();
                async move {
                    service
                        .delete_revision(&tenant, &principal, input.id, input.revision_id)
                        .await?;
                    Ok::<_, Error>(Deleted::new(input.revision_id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(CONTENT_DELETE),
    ]
}

pub(crate) fn previews(service: &Arc<PreviewService>) -> Vec<Tool> {
    let issue = service.clone();
    vec![
        Tool::new(
            "create_preview_token",
            "Make a token that opens the draft of a post or page without signing in \
             (`GET /api/v1/content/public/preview?token=…`), for a few minutes. Anyone who has it can read the draft: give it \
             only to the people who should see it.",
            move |tenant: TenantContext, principal: Principal, input: EntryId| {
                let service = issue.clone();
                async move {
                    let (token, expires_at) = service.issue(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(PreviewTokenResponse { token, expires_at })
                }
            },
        )
        .requires(CONTENT_WRITE),
    ]
}

pub(crate) fn restrictions(service: &Arc<EntryService>) -> Vec<Tool> {
    let (get, erase) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "get_restriction",
            "Get one legal restriction by id, with the original content kept as evidence.",
            move |tenant: TenantContext, principal: Principal, input: RestrictionId| {
                let service = get.clone();
                async move {
                    let (restriction, content) =
                        service.restriction(&tenant, &principal, input.id).await?;
                    let restriction = restriction.into();
                    Ok::<_, Error>(RestrictionDetailResponse { restriction, content })
                }
            },
        )
        .requires(CONTENT_RESTRICTIONS_MANAGE)
        .or_requires(CONTENT_RESTRICTIONS_LIFT)
        .also_requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "erase_restriction_content",
            "Erase for good the original content kept with a LIFTED legal restriction, for someone who has the right to have \
             it destroyed. The rest of the record stays. It cannot be undone.",
            move |tenant: TenantContext, principal: Principal, input: EraseContentInput| {
                let service = erase.clone();
                async move {
                    let why = &input.erase_reason;
                    let erased = service
                        .erase_restriction_content(&tenant, &principal, input.id, why)
                        .await?;
                    Ok::<_, Error>(RestrictionResponse::from(erased))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires_approval_for_agent()
        .requires(CONTENT_RESTRICTIONS_LIFT)
        .also_requires(CONTENT_READ),
    ]
}
