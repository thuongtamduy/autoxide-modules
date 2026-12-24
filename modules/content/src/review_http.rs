//! Endpoint REST và tool MCP của nhãn AI (`ai_label.rs`) và gửi duyệt (`review.rs`). Handler: lấy vào → kiểm permission
//! (cổng đầu; service kiểm "mục của mình") → gọi service → trả envelope. Tool gọi đúng hàm service đó.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ai_label::{AiLabel, AiState, via_tool};
use crate::http::version;
use crate::permissions::{CONTENT_PUBLISH, CONTENT_READ, CONTENT_WRITE, CONTENT_WRITE_OWN};
use crate::review::ReviewItem;
use crate::service::EntryService;
use crate::tools::{EntryId, expected_version};

pub(crate) fn routes(service: Arc<EntryService>) -> Routes {
    routes![get_ai, set_ai, request_review, cancel_review, list_reviews].with_state(service)
}

/// AI label and review state of the draft of a post or page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AiStateResponse {
    entry_id: Uuid,
    /// `none`, `ai_assisted` (an AI helped: spelling, summary, translation…) or `ai_generated` (an AI made most of it).
    /// Copied to the published version when the entry is published; the public endpoints return it.
    #[schema(example = "ai_generated")]
    label: String,
    /// Whether the draft waits for a person with `content.publish` to review and publish it.
    review_pending: bool,
    /// When the review was requested; `null` when none is pending.
    review_requested_at: Option<Timestamp>,
    /// Who requested it; `null` when none is pending or that account was deleted.
    review_requested_by: Option<Uuid>,
    /// Version of the entry: the `ETag`, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<AiState> for AiStateResponse {
    fn from(state: AiState) -> Self {
        AiStateResponse {
            entry_id: state.entry_id,
            label: state.label.as_str().to_owned(),
            review_pending: state.review_pending,
            review_requested_at: state.review_requested_at,
            review_requested_by: state.review_requested_by,
            version: version(state.version),
        }
    }
}

fn tagged(state: AiState) -> Tagged<AiStateResponse> {
    Tagged { version: state.version, data: state.into() }
}

/// An entry waiting for a review.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ReviewResponse {
    entry_id: Uuid,
    /// `post` or `page`; `null` if the entry was deleted a moment ago.
    #[schema(example = "post")]
    kind: Option<String>,
    #[schema(example = "vi")]
    locale: Option<String>,
    #[schema(example = "Đường đến Đà Lạt")]
    title: Option<String>,
    /// `draft`, `published` (with unpublished changes) or `archived`.
    status: Option<String>,
    /// AI label of the draft: `none`, `ai_assisted` or `ai_generated`.
    #[schema(example = "ai_generated")]
    label: String,
    review_requested_at: Option<Timestamp>,
    review_requested_by: Option<Uuid>,
}

impl From<ReviewItem> for ReviewResponse {
    fn from(item: ReviewItem) -> Self {
        let label = item.row.label().as_str().to_owned();
        let entry = item.entry;
        ReviewResponse {
            entry_id: item.row.entry_id,
            kind: entry.as_ref().map(|entry| entry.kind.clone()),
            locale: entry.as_ref().map(|entry| entry.locale.clone()),
            title: entry.as_ref().map(|entry| entry.title.clone()),
            status: entry.map(|entry| entry.status),
            label,
            review_requested_at: item.row.review_requested_at,
            review_requested_by: item.row.review_requested_by,
        }
    }
}

/// A new AI label for the draft.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetAiLabelRequest {
    /// `none`, `ai_assisted` or `ai_generated`. Anyone who can change the entry can raise it; only a person with
    /// `content.publish` can lower it (never an AI agent).
    #[schema(example = "ai_assisted")]
    label: String,
}

fn parse_label(raw: &str) -> Result<AiLabel, Error> {
    AiLabel::parse(raw).ok_or_else(|| {
        Error::validation(vec![FieldError::new(
            "label",
            "one_of",
            "must be `none`, `ai_assisted` or `ai_generated`",
        )])
    })
}

/// Get the AI label and review state of a post or page.
///
/// Requires `content.read`.
#[endpoint(
    get,
    path = "/entries/{id}/ai",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 200, description = "The AI label and review state.", body = Data<AiStateResponse>, etag),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
    )
)]
async fn get_ai(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<AiStateResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(tagged(service.ai_state(&tenant, &principal, id).await?))
}

/// Set the AI label of the draft of a post or page.
///
/// Requires `content.write` (or `content.write_own` for an entry you created yourself) and the `If-Match` header.
/// Lowering the label needs a person with `content.publish`. The published version keeps its label until the entry is
/// published again. Sends `content.entry_ai_label_changed`.
#[endpoint(
    put,
    path = "/entries/{id}/ai",
    permission = ["content.write", "content.write_own"],
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    request_body = SetAiLabelRequest,
    responses(
        (status = 200, description = "The AI label and review state after the change.", body = Data<AiStateResponse>, etag),
        (status = 403, description = "Lowering the label without being a person with `content.publish`; code `content.ai_label_locked`. Only `content.write_own`, and the entry was not created by you; code `permission_denied`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "`label` is not one of the values; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_ai(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetAiLabelRequest>,
) -> Result<Tagged<AiStateResponse>, Error> {
    crate::scope::may_attempt_any(&principal, &[&CONTENT_WRITE, &CONTENT_WRITE_OWN])?;
    let expected = if_match.required()?;
    let label = parse_label(&input.label)?;
    Ok(tagged(service.set_ai_label(&tenant, &principal, id, label, expected).await?))
}

/// Send the draft of a post or page for review.
///
/// Requires `content.write` (or `content.write_own` for an entry you created yourself). A person with
/// `content.publish` reviews it and publishes it (`POST /entries/{id}/publish`), which marks the published version
/// `reviewed`. An entry labelled `ai_generated` can only be published by a person, so an AI agent sends it for review.
/// Asking again while it waits changes nothing. Sends `content.entry_review_requested`.
#[endpoint(
    post,
    path = "/entries/{id}/request-review",
    permission = ["content.write", "content.write_own"],
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 200, description = "The review state: `review_pending` is `true`.", body = Data<AiStateResponse>, etag),
        (status = 403, description = "Only `content.write_own`, and the entry was not created by you; code `permission_denied`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "The entry is published and its draft has no unpublished changes; code `content.nothing_to_review`.", body = Problem),
    )
)]
async fn request_review(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<AiStateResponse>, Error> {
    crate::scope::may_attempt_any(&principal, &[&CONTENT_WRITE, &CONTENT_WRITE_OWN])?;
    Ok(tagged(service.request_review(&tenant, &principal, id).await?))
}

/// Withdraw or decline the review request of a post or page.
///
/// Requires `content.publish` (decline), or `content.write` / `content.write_own` for an entry you can change
/// (withdraw). Sends `content.entry_review_canceled`.
#[endpoint(
    delete,
    path = "/entries/{id}/request-review",
    permission = ["content.publish", "content.write", "content.write_own"],
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 200, description = "The review state: `review_pending` is `false`.", body = Data<AiStateResponse>, etag),
        (status = 403, description = "Only `content.write_own`, and the entry was not created by you; code `permission_denied`.", body = Problem),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "The entry is not waiting for a review; code `content.review_not_requested`.", body = Problem),
    )
)]
async fn cancel_review(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<AiStateResponse>, Error> {
    crate::scope::may_attempt_any(
        &principal,
        &[&CONTENT_PUBLISH, &CONTENT_WRITE, &CONTENT_WRITE_OWN],
    )?;
    Ok(tagged(service.cancel_review(&tenant, &principal, id).await?))
}

/// List the posts and pages waiting for a review.
///
/// Requires `content.read`. Ordered by entry id (newest entry first unless `order=asc`).
#[endpoint(
    get,
    path = "/reviews",
    permission = "content.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of entries waiting for a review.", body = Page<ReviewResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_reviews(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<ReviewResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list_reviews(&tenant, &principal, &request).await?.map(ReviewResponse::from))
}

/// An entry and the AI label to set.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetAiLabelInput {
    /// Id of the entry.
    id: Uuid,
    /// `none`, `ai_assisted` or `ai_generated`. An AI agent can only raise it.
    label: String,
    /// The `version` of the entry you read, or `*`.
    version: String,
}

pub(crate) fn tools(service: &Arc<EntryService>) -> Vec<Tool> {
    let (get, set, request, cancel, list) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "get_ai_label",
            "Get the AI label (`none`, `ai_assisted`, `ai_generated`) and review state of the draft of a post or page.",
            move |tenant: TenantContext, principal: Principal, input: EntryId| {
                let service = get.clone();
                async move {
                    Ok::<_, Error>(AiStateResponse::from(service.ai_state(&tenant, &principal, input.id).await?))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "set_ai_label",
            "Set the AI label of the draft of a post or page. Entries you create or change here are labelled \
             `ai_generated` already; an AI agent can raise the label but never lower it (`content.ai_label_locked`). \
             Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: SetAiLabelInput| {
                let service = set.clone();
                let principal = via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let label = parse_label(&input.label)?;
                    let state =
                        service.set_ai_label(&tenant, &principal, input.id, label, expected).await?;
                    Ok::<_, Error>(AiStateResponse::from(state))
                }
            },
        )
        .requires(CONTENT_WRITE)
        .or_requires(CONTENT_WRITE_OWN),
        Tool::new(
            "request_review",
            "Send the draft of a post or page for review: a person with `content.publish` reviews and publishes it. \
             An entry labelled `ai_generated` (every entry an AI agent creates) cannot be published by an agent: \
             send it for review instead. Asking again while it waits changes nothing.",
            move |tenant: TenantContext, principal: Principal, input: EntryId| {
                let service = request.clone();
                let principal = via_tool(principal);
                async move {
                    let state = service.request_review(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(AiStateResponse::from(state))
                }
            },
        )
        .requires(CONTENT_WRITE)
        .or_requires(CONTENT_WRITE_OWN),
        Tool::new(
            "cancel_review",
            "Withdraw (or, with `content.publish`, decline) the review request of a post or page \
             (`content.review_not_requested` when none waits).",
            move |tenant: TenantContext, principal: Principal, input: EntryId| {
                let service = cancel.clone();
                let principal = via_tool(principal);
                async move {
                    let state = service.cancel_review(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(AiStateResponse::from(state))
                }
            },
        )
        .requires(CONTENT_PUBLISH)
        .or_requires(CONTENT_WRITE)
        .or_requires(CONTENT_WRITE_OWN),
        Tool::new(
            "list_reviews",
            "List the posts and pages waiting for a review; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = list.clone();
                async move {
                    let page = service.list_reviews(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<ReviewResponse>, Error>(page.map(ReviewResponse::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
    ]
}
