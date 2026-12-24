//! Endpoint quản trị bình luận, dưới `/api/v1/engage/…`: hàng chờ và quyết định, hàng việc báo vi phạm, tài khoản bình
//! luận và lệnh chặn, đóng / mở theo bài, nhật ký. Handler chốt sớm permission, service kiểm nút của dòng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::Deserialize;
use uuid::Uuid;

use super::commenters::NewBlock;
use super::moderation::{Decision, Filter};
use super::reports::NewRequest;
use super::service::Comments;
use super::views::{
    CommentActionResponse, CommentBlockResponse, CommentReportResponse, CommentResponse,
    CommentThreadResponse, CommentVerdict, CommenterResponse, TakedownSource,
};
use crate::permissions::{COMMENTS_DELETE, COMMENTS_MANAGE, COMMENTS_MODERATE, COMMENTS_READ};

pub(crate) use super::views::version;

pub(crate) fn routes(service: Arc<Comments>) -> Routes {
    // Duyệt, gỡ, chặn có hạn luật đặt: không dừng vì khách đang ở chế độ chỉ đọc (bình luận cũ vẫn hiện).
    let duties = routes![moderate_comment, delete_comment, request_takedown, block_commenter]
        .allowed_while_read_only();
    let others = routes![
        list_all_comments,
        get_comment,
        list_reports,
        list_actions,
        get_commenter,
        list_blocks,
        lift_block,
        list_threads,
        change_thread,
    ];
    duties.merge(others).with_state(service)
}

/// Which comments.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CommentsQuery {
    /// `pending` (the queue), `published`, `rejected`, `spam`, `removed` or `deleted`.
    status: Option<String>,
    /// Only comments under this post or page.
    entry_id: Option<Uuid>,
    /// Only comments of this account, in every status, also those taken down.
    author_id: Option<Uuid>,
}

/// List comments
///
/// Requires `engage.comments.read`. Comments of the caller's units of the organization tree, in every status, newest
/// first; `status=pending` is the queue to moderate. Reading comments here is recorded in the audit log.
#[endpoint(
    get,
    path = "/comments",
    permission = "engage.comments.read",
    params(CommentsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of comments.", body = Page<CommentResponse>),
        (status = 422, description = "The status or a page parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_all_comments(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<CommentsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<CommentResponse>, Error> {
    principal.may_attempt(&COMMENTS_READ)?;
    let request = PageRequest::try_from(page)?;
    let filter =
        Filter { status: query.status, entry_id: query.entry_id, author_id: query.author_id };
    Ok(service.list(&tenant, &principal, filter, &request).await?.map(CommentResponse::from))
}

/// Get a comment
///
/// Requires `engage.comments.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/comments/{id}",
    permission = "engage.comments.read",
    params(("id" = Uuid, Path, description = "Id of the comment.")),
    responses(
        (status = 200, description = "The comment.", body = Data<CommentResponse>, etag),
        (status = 404, description = "No comment with this id in your units; code `engage.comment_not_found`.", body = Problem),
    )
)]
async fn get_comment(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CommentResponse>, Error> {
    principal.may_attempt(&COMMENTS_READ)?;
    let comment = service.get(&tenant, &principal, id).await?;
    Ok(Tagged { version: comment.updated_at, data: comment.into() })
}

/// A moderator's decision about a comment.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModerateCommentRequest {
    /// `approve` shows it (and restores one that was taken down, or dismisses its reports); `reject` hides it; `spam` hides
    /// it and makes the author wait for approval again; `take_down` removes it for breaking the law: the original is kept
    /// for 24 months and it counts as a violation of the account.
    verdict: CommentVerdict,
    /// Note for the moderation log, at most 1000 characters. Required to dismiss an open takedown request: `approve`,
    /// or `reject` / `spam` for a comment already refused.
    reason: Option<String>,
    /// Law, or request of the authorities, the comment is taken down for (at most 500 characters): required for
    /// `take_down`, and shown to the author.
    basis: Option<String>,
}

/// Decide on a comment
///
/// Requires `engage.comments.moderate`, `engage.comments.read` and `If-Match`. Every decision also answers the open reports of the comment. It
/// takes effect at once; shared caches show the old answer for at most a minute.
#[endpoint(
    post,
    path = "/comments/{id}/moderate",
    permission = "engage.comments.moderate",
    params(("id" = Uuid, Path, description = "Id of the comment."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; it changed since, or got a new report: `412`.")),
    request_body = ModerateCommentRequest,
    responses(
        (status = 200, description = "The comment after the decision.", body = Data<CommentResponse>, etag),
        (status = 404, description = "No comment with this id in your units; code `engage.comment_not_found`.", body = Problem),
        (status = 409, description = "Code `engage.comment_kept_by_law` (a comment taken down can only be restored), `engage.comment_takedown_requested` (an open takedown request about a comment not refused yet: take it down, or approve it with a reason), `engage.comment_deleted_by_author` or `engage.comment_text_deleted`.", body = Problem),
        (status = 412, description = "The comment changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The basis or reason is missing or not valid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn moderate_comment(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<ModerateCommentRequest>,
) -> Result<Tagged<CommentResponse>, Error> {
    principal.may_attempt(&COMMENTS_MODERATE)?;
    let expected = if_match.required()?;
    let decision =
        Decision { verdict: input.verdict.into(), reason: input.reason, basis: input.basis };
    let comment = service.moderate(&tenant, &principal, id, decision, expected).await?;
    Ok(Tagged { version: comment.updated_at, data: comment.into() })
}

/// Delete a comment for good
///
/// Requires `engage.comments.delete` and `If-Match`. A comment with replies loses its text and author; its place stays.
/// The moderation log stays for 24 months. To hide a comment, reject it instead.
#[endpoint(
    delete,
    path = "/comments/{id}",
    permission = "engage.comments.delete",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the comment."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No comment with this id in your units; code `engage.comment_not_found`.", body = Problem),
        (status = 409, description = "It was taken down for breaking the law and must be kept (code `engage.comment_kept_by_law`), or has open reports (code `engage.comment_has_open_reports`).", body = Problem),
        (status = 412, description = "The comment changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_comment(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&COMMENTS_DELETE)?;
    let expected = if_match.required()?;
    service.delete(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// A request to take a comment down.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommentTakedownRequest {
    /// `authority` (to answer within 24 hours, 6 when `urgent`) or `self_found` (you found it yourself: 24 hours).
    source: TakedownSource,
    /// An urgent request of the authorities (a threat to national security): 6 hours.
    #[serde(default)]
    urgent: bool,
    /// `illegal`, `abuse`, `spam`, `privacy`, `copyright` or `other`.
    #[schema(example = "illegal")]
    reason: String,
    /// At most 1000 characters.
    note: Option<String>,
    /// Number of the document or code of the request, at most 200 characters; required for `authority`.
    reference: Option<String>,
    /// When you received the request (UTC), at most 30 days ago; the deadline runs from it. Omitted: now.
    received_at: Option<Timestamp>,
}

/// Record a request to take a comment down
///
/// Requires `engage.comments.moderate` and `engage.comments.read`. Puts it in the queue of `GET /engage/comment-reports` with its legal deadline.
/// The comment stays as it is until you decide with `POST /engage/comments/{id}/moderate`.
#[endpoint(
    post,
    path = "/comments/{id}/takedown-requests",
    permission = "engage.comments.moderate",
    params(("id" = Uuid, Path, description = "Id of the comment.")),
    request_body = CommentTakedownRequest,
    responses(
        (status = 201, description = "Recorded.", body = Data<CommentReportResponse>),
        (status = 404, description = "No comment with this id in your units; code `engage.comment_not_found`.", body = Problem),
        (status = 409, description = "It is already taken down (code `engage.comment_kept_by_law`) or its text is gone (code `engage.comment_text_deleted`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn request_takedown(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CommentTakedownRequest>,
) -> Result<Created<CommentReportResponse>, Error> {
    principal.may_attempt(&COMMENTS_MODERATE)?;
    let request = NewRequest {
        source: input.source.with_urgency(input.urgent)?,
        reason: input.reason,
        note: input.note,
        reference: input.reference,
        received_at: input.received_at,
    };
    let report = service.request_takedown(&tenant, &principal, id, request).await?;
    Ok(Created::new(format!("/engage/comments/{id}"), report.into()))
}

/// Which reports.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ReportsQuery {
    /// `open` (the default), `upheld` or `dismissed`.
    status: Option<String>,
    /// Only reports about this comment.
    comment_id: Option<Uuid>,
}

/// List reports and takedown requests
///
/// Requires `engage.comments.read`. The nearest legal deadline first. Answer them with
/// `POST /engage/comments/{id}/moderate`.
#[endpoint(
    get,
    path = "/comment-reports",
    permission = "engage.comments.read",
    params(ReportsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of reports.", body = Page<CommentReportResponse>),
        (status = 422, description = "The status or a page parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_reports(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ReportsQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<CommentReportResponse>, Error> {
    principal.may_attempt(&COMMENTS_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service
        .reports(&tenant, &principal, query.status.as_deref(), query.comment_id, &request)
        .await?;
    Ok(page.map(CommentReportResponse::from))
}

/// Which lines of the log.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ActionsQuery {
    /// Only what happened to this comment.
    comment_id: Option<Uuid>,
    /// Only what happened to the comments and blocks of this account.
    user_id: Option<Uuid>,
}

/// Read the moderation log
///
/// Requires `engage.comments.read`. Who did what, when and on which ground; kept for 24 months, never changed.
#[endpoint(
    get,
    path = "/comment-actions",
    permission = "engage.comments.read",
    params(ActionsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of the log, newest first.", body = Page<CommentActionResponse>),
        (status = 422, description = "A page parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_actions(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ActionsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<CommentActionResponse>, Error> {
    principal.may_attempt(&COMMENTS_READ)?;
    let request = PageRequest::try_from(page)?;
    let page =
        service.actions(&tenant, &principal, query.comment_id, query.user_id, &request).await?;
    Ok(page.map(CommentActionResponse::from))
}

/// Get a commenter
///
/// Requires `engage.comments.read`. How often the account broke the law, the block the law suggests for it (you decide),
/// and its blocks. Read all its comments with `GET /engage/comments?author_id=`.
#[endpoint(
    get,
    path = "/commenters/{user_id}",
    permission = "engage.comments.read",
    params(("user_id" = Uuid, Path, description = "Id of the account.")),
    responses(
        (status = 200, description = "The commenter.", body = Data<CommenterResponse>),
        (status = 404, description = "The account has no comment in your units; code `engage.commenter_not_found`.", body = Problem),
    )
)]
async fn get_commenter(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Path(user_id): Path<Uuid>,
) -> Result<Data<CommenterResponse>, Error> {
    principal.may_attempt(&COMMENTS_READ)?;
    Ok(Data { data: service.commenter(&tenant, &principal, user_id).await?.into() })
}

/// A block to set.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommentBlockRequest {
    /// Unit of the organization tree where the account may not comment, with every unit below it. Omitted: the only unit
    /// you manage (the whole tenant when you manage all of it).
    org_id: Option<Uuid>,
    /// Days from now, 1 to 180. Omitted: until you lift it.
    #[schema(example = 30)]
    days: Option<i64>,
    /// Why, for the moderation log; 1 to 1000 characters.
    reason: String,
    /// The authorities asked for it.
    #[serde(default)]
    by_authority: bool,
}

/// Block a commenter
///
/// Requires `engage.comments.manage` and `engage.comments.read`. The account cannot write, answer or change comments there; what it wrote stays. It
/// can still sign in, delete its comments and report others.
#[endpoint(
    post,
    path = "/commenters/{user_id}/blocks",
    permission = "engage.comments.manage",
    params(("user_id" = Uuid, Path, description = "Id of the account.")),
    request_body = CommentBlockRequest,
    responses(
        (status = 201, description = "Blocked.", body = Data<CommentBlockResponse>),
        (status = 403, description = "The unit is not one you manage; code `org_out_of_scope`.", body = Problem),
        (status = 404, description = "The account has no comment in your units; code `engage.commenter_not_found`.", body = Problem),
        (status = 409, description = "Already blocked there; code `engage.commenter_already_blocked`.", body = Problem),
        (status = 422, description = "A value is invalid, or you manage several units and named none; see `errors`.", body = Problem),
    )
)]
async fn block_commenter(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Path(user_id): Path<Uuid>,
    ValidJson(input): ValidJson<CommentBlockRequest>,
) -> Result<Created<CommentBlockResponse>, Error> {
    principal.may_attempt(&COMMENTS_MANAGE)?;
    principal.may_attempt(&COMMENTS_READ)?;
    let block = NewBlock {
        org_id: input.org_id,
        days: input.days,
        reason: input.reason,
        by_authority: input.by_authority,
    };
    let block = service.block(&tenant, &principal, user_id, block).await?;
    Ok(Created::new(format!("/engage/commenters/{user_id}"), block.into()))
}

/// Which blocks.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct BlocksQuery {
    /// Only blocks of this account.
    user_id: Option<Uuid>,
    /// `true`: only blocks in force now; `false`: only those that ended.
    active: Option<bool>,
}

/// List blocks of commenters
///
/// Requires `engage.comments.read`. Newest first; ended blocks stay for 24 months.
#[endpoint(
    get,
    path = "/comment-blocks",
    permission = "engage.comments.read",
    params(BlocksQuery, PageQuery),
    responses(
        (status = 200, description = "One page of blocks.", body = Page<CommentBlockResponse>),
        (status = 422, description = "A page parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_blocks(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<BlocksQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<CommentBlockResponse>, Error> {
    principal.may_attempt(&COMMENTS_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.blocks(&tenant, &principal, query.user_id, query.active, &request).await?;
    Ok(page.map(CommentBlockResponse::from))
}

/// Why a block is lifted.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LiftCommentBlockRequest {
    /// For the moderation log; 1 to 1000 characters.
    reason: String,
}

/// Lift a block
///
/// Requires `engage.comments.manage`. The account can comment again at once. A block that already ended is returned as it
/// is.
#[endpoint(
    post,
    path = "/comment-blocks/{id}/lift",
    permission = "engage.comments.manage",
    params(("id" = Uuid, Path, description = "Id of the block.")),
    request_body = LiftCommentBlockRequest,
    responses(
        (status = 200, description = "The block after the change.", body = Data<CommentBlockResponse>),
        (status = 404, description = "No block with this id in your units; code `engage.comment_block_not_found`.", body = Problem),
        (status = 422, description = "The reason is missing or not valid; see `errors`.", body = Problem),
    )
)]
async fn lift_block(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<LiftCommentBlockRequest>,
) -> Result<Data<CommentBlockResponse>, Error> {
    principal.may_attempt(&COMMENTS_MANAGE)?;
    Ok(Data { data: service.lift(&tenant, &principal, id, &input.reason).await?.into() })
}

/// List the posts that have comments
///
/// Requires `engage.comments.read`. One item per post that got a comment or was closed, newest first.
#[endpoint(
    get,
    path = "/comment-threads",
    permission = "engage.comments.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of posts.", body = Page<CommentThreadResponse>),
        (status = 422, description = "A page parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_threads(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<CommentThreadResponse>, Error> {
    principal.may_attempt(&COMMENTS_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.threads(&tenant, &principal, &request).await?.map(CommentThreadResponse::from))
}

/// Whether a post takes comments.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommentThreadRequest {
    /// `true`: take no new comment; those already there stay.
    closed: bool,
}

/// Close or open the comments of a post
///
/// Requires `engage.comments.manage`. Works before the first comment too. `If-Match` is optional, because a post without
/// comments has no version yet and sending the same value twice changes nothing.
#[endpoint(
    put,
    path = "/comment-threads/{entry_id}",
    permission = "engage.comments.manage",
    params(("entry_id" = Uuid, Path, description = "Id of the post or page."), ("If-Match" = Option<String>, Header, description = "The `version` you read; it changed since: `412`.")),
    request_body = CommentThreadRequest,
    responses(
        (status = 200, description = "The comments of the post after the change.", body = Data<CommentThreadResponse>, etag),
        (status = 404, description = "No post with this id in your units; code `engage.comment_entry_not_found`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn change_thread(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Path(entry_id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<CommentThreadRequest>,
) -> Result<Tagged<CommentThreadResponse>, Error> {
    principal.may_attempt(&COMMENTS_MANAGE)?;
    let expected = if_match.expected()?;
    let thread = service.set_closed(&tenant, &principal, entry_id, input.closed, expected).await?;
    Ok(Tagged { version: thread.updated_at, data: thread.into() })
}
