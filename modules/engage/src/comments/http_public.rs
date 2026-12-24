//! Endpoint cho website: đọc luồng (không đăng nhập, cache được), viết / sửa / xoá bình luận của mình (đăng nhập), báo vi
//! phạm (ai cũng được). Dưới `/api/v1/engage/public/…`.
//!
//! Câu trả lời đọc công khai không chứa id tài khoản, trạng thái duyệt hay lý do gỡ. Thứ gắn với người gọi là `NoStore`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    ClientInfo, NoContent, NoStore, Params, Path, PublicCache, Query, Routes, Schema, State,
    ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Accepted, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use content::api::SiteChoice;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::accounts::Me;
use super::entity::{Comment, status};
use super::reading::Shown;
use super::reports::NewReport;
use super::service::Comments;
use super::text;
use super::writing::NewComment;

/// Số bài tối đa một lần hỏi số đếm.
const COUNTS_MAX: usize = 100;
/// CDN giữ câu trả lời cũ tối đa chừng này giây, kể cả lúc nó đang hỏi lại: gỡ bình luận phải có hiệu lực ngay.
const SHARED_CACHE_SECONDS: u32 = 60;

pub(crate) fn routes(service: Arc<Comments>) -> Routes {
    // Báo vi phạm và xoá bình luận của mình: quyền của người đọc, chạy cả khi khách đang ở chế độ chỉ đọc.
    let duties = routes![delete_my_comment, report_comment].allowed_while_read_only();
    let others = routes![
        list_comments,
        write_comment,
        list_replies,
        count_comments,
        my_profile,
        set_my_name,
        my_comments,
        edit_comment,
    ];
    duties.merge(others).with_state(service)
}

/// Which website asks.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct SiteQuery {
    /// Key of the website (tenant setting `content.sites`): only posts of its unit of the organization tree and of the
    /// units above it. Omitted: the website of the domain the request came
    /// through, when that domain is attached to a unit; else any post of the tenant.
    site: Option<String>,
}

// ---- đọc ------------------------------------------------------------------------------------------------------

/// A comment as readers see it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicComment {
    id: Uuid,
    /// `published`; `deleted` (its author deleted it) or `hidden` for a top-level comment that is not shown any more but
    /// still has replies: show a placeholder.
    #[schema(example = "published")]
    state: String,
    /// Name its author chose: plain text, escape it when you put it in HTML. `null` when `state` is not `published`.
    #[schema(example = "Lan Anh")]
    author_name: Option<String>,
    /// The comment as written: plain text, never insert it as HTML. `null` when `state` is not `published`.
    body: Option<String>,
    /// The comment as safe HTML built by the server: everything escaped, line breaks as `<br>`, `http(s)` addresses as
    /// links with `rel="nofollow ugc noopener"`. `null` when `state` is not `published`.
    body_html: Option<String>,
    /// The comment this one answers; `null` for a top-level comment.
    reply_to_id: Option<Uuid>,
    /// Name of the author of that comment (plain text), while it is shown.
    reply_to_name: Option<String>,
    /// Replies shown under a top-level comment; `0` for a reply.
    reply_count: i32,
    created_at: Timestamp,
    /// When its author last changed it.
    edited_at: Option<Timestamp>,
}

impl From<Shown> for PublicComment {
    fn from(shown: Shown) -> Self {
        let text = shown.text();
        let (author_name, body) = (text.map(|(name, _)| name), text.map(|(_, body)| body));
        let state = if text.is_some() {
            "published"
        } else if shown.comment.is(status::DELETED) {
            "deleted"
        } else {
            "hidden"
        };
        PublicComment {
            id: shown.comment.id,
            state: state.to_owned(),
            author_name: author_name.map(str::to_owned),
            body: body.map(str::to_owned),
            body_html: body.map(text::to_html),
            reply_to_id: shown.comment.reply_to_id,
            edited_at: text.and(shown.comment.edited_at),
            reply_count: shown.comment.reply_count,
            created_at: shown.comment.created_at,
            reply_to_name: shown.reply_to_name,
        }
    }
}

/// Read the comments of a post
///
/// Top-level comments, newest first unless `order=asc`; read the replies of one with
/// `GET /engage/public/comments/{id}/replies`. No sign-in needed; shared caches may keep the answer.
#[endpoint(
    get,
    path = "/public/entries/{entry_id}/comments",
    public,
    params(("entry_id" = Uuid, Path, description = "Id of the published post or page."), SiteQuery, PageQuery),
    responses(
        (status = 200, description = "One page of top-level comments.", body = Page<PublicComment>),
        (status = 404, description = "No published post with this id on this website (code `engage.comment_entry_not_found`), or no website with this key (code `engage.site_not_found`).", body = Problem),
        (status = 422, description = "A page parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_comments(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(entry_id): Path<Uuid>,
    Query(site): Query<SiteQuery>,
    Query(page): Query<PageQuery>,
) -> Result<PublicCache<Page<PublicComment>>, Error> {
    let request = PageRequest::try_from(page)?;
    let page = service
        .roots(&tenant, entry_id, SiteChoice::of(site.site.as_deref(), &domain), &request)
        .await?;
    Ok(PublicCache::revalidate_for(page.map(PublicComment::from), SHARED_CACHE_SECONDS))
}

/// Read the replies to a comment
///
/// Every reply under a top-level comment, also replies to replies (`reply_to_id` says which one); send `order=asc` for a
/// conversation in reading order. No sign-in needed; shared caches may keep the answer.
#[endpoint(
    get,
    path = "/public/comments/{id}/replies",
    public,
    params(("id" = Uuid, Path, description = "Id of the top-level comment."), SiteQuery, PageQuery),
    responses(
        (status = 200, description = "One page of replies.", body = Page<PublicComment>),
        (status = 404, description = "No top-level comment with this id is shown (code `engage.comment_not_found`), or no website with this key (code `engage.site_not_found`).", body = Problem),
        (status = 422, description = "A page parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_replies(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(id): Path<Uuid>,
    Query(site): Query<SiteQuery>,
    Query(page): Query<PageQuery>,
) -> Result<PublicCache<Page<PublicComment>>, Error> {
    let request = PageRequest::try_from(page)?;
    let page = service
        .replies(&tenant, id, SiteChoice::of(site.site.as_deref(), &domain), &request)
        .await?;
    Ok(PublicCache::revalidate_for(page.map(PublicComment::from), SHARED_CACHE_SECONDS))
}

/// The posts to count for.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CountsQuery {
    /// Ids of posts or pages, separated by commas (at most 100).
    entry_ids: String,
}

/// How many comments a post has.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CommentCount {
    entry_id: Uuid,
    /// Comments shown, replies included.
    #[schema(example = 12)]
    count: i32,
    /// `false`: the post takes no new comment (the whole website may also have comments off:
    /// `GET /engage/public/features`).
    open: bool,
}

/// Count the comments of posts
///
/// For lists of posts. Posts that are not published, or not on this website, are left out. No sign-in needed; shared
/// caches may keep the answer.
#[endpoint(
    get,
    path = "/public/comments/counts",
    public,
    params(CountsQuery, SiteQuery),
    responses(
        (status = 200, description = "One item per published post.", body = Data<Vec<CommentCount>>),
        (status = 404, description = "No website with this key (code `engage.site_not_found`).", body = Problem),
        (status = 422, description = "`entry_ids` is not a list of 1 to 100 ids.", body = Problem),
    )
)]
async fn count_comments(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<CountsQuery>,
    Query(site): Query<SiteQuery>,
) -> Result<PublicCache<Data<Vec<CommentCount>>>, Error> {
    let ids = entry_ids(&query.entry_ids)?;
    let counts =
        service.counts(&tenant, &ids, SiteChoice::of(site.site.as_deref(), &domain)).await?;
    let data = counts
        .into_iter()
        .map(|count| CommentCount {
            entry_id: count.entry_id,
            count: count.count,
            open: count.open,
        })
        .collect();
    Ok(PublicCache::revalidate_for(Data { data }, SHARED_CACHE_SECONDS))
}

fn entry_ids(raw: &str) -> Result<Vec<Uuid>, Error> {
    let ids: Option<Vec<Uuid>> =
        raw.split(',').take(COUNTS_MAX + 1).map(|id| id.trim().parse().ok()).collect();
    ids.filter(|ids| ids.len() <= COUNTS_MAX).ok_or_else(|| {
        Error::validation(vec![
            FieldError::new("entry_ids", "format", "must be 1 to {max} ids separated by commas")
                .with_param("max", COUNTS_MAX),
        ])
    })
}

// ---- viết ------------------------------------------------------------------------------------------------------

/// What you send to write a comment.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteCommentRequest {
    /// Plain text, 1 to 3000 characters. Line breaks are kept; `http(s)` addresses become links. HTML and Markdown show as
    /// typed.
    body: String,
    /// Comment to answer: one that is shown under the same post. Omitted: a new top-level comment.
    reply_to_id: Option<Uuid>,
    /// Trap for robots: put this field in the form, hidden from people, and send what it holds. People leave it empty.
    website: Option<String>,
}

/// A comment the server took.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CommentReceipt {
    /// Id of the comment.
    id: Uuid,
    created_at: Timestamp,
}

/// Write a comment
///
/// Any signed-in person whose account verified a Vietnamese mobile phone number (`POST /auth/me/phone`) and has a name to
/// show (`PUT /engage/public/comments/me`). The answer is the same whether the comment shows at once or waits for a
/// moderator: tell the reader it was received, and read `GET /engage/public/comments/mine` for its status. At most 20
/// comments and changes per hour and account.
#[endpoint(
    post,
    path = "/public/entries/{entry_id}/comments",
    signed_in,
    params(("entry_id" = Uuid, Path, description = "Id of the published post or page."), SiteQuery),
    request_body = WriteCommentRequest,
    responses(
        (status = 202, description = "Received.", body = Data<CommentReceipt>),
        (status = 403, description = "Code `engage.comments_verification_required` (verify a Vietnamese mobile number first), `engage.commenter_blocked`, `engage.comments_person_required` (an API key, app or agent), or `org_frozen` (this website is suspended).", body = Problem),
        (status = 404, description = "No published post with this id on this website (code `engage.comment_entry_not_found`), the comment to answer is not shown (code `engage.comment_not_found`), or no website with this key (code `engage.site_not_found`).", body = Problem),
        (status = 409, description = "Code `engage.comments_off` (this website takes no comments), `engage.comments_closed` (this post does not), `engage.comments_name_required` (choose a name first) or `engage.comment_duplicate`.", body = Problem),
        (status = 422, description = "The text is empty, too long or has forbidden characters; see `errors`.", body = Problem),
        (status = 429, description = "Too many comments; code `engage.too_many_submissions`, wait the seconds in `Retry-After`.", body = Problem),
    )
)]
async fn write_comment(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    domain: RequestDomain,
    principal: Principal,
    Path(entry_id): Path<Uuid>,
    Query(site): Query<SiteQuery>,
    ValidJson(input): ValidJson<WriteCommentRequest>,
) -> Result<Accepted<CommentReceipt>, Error> {
    let input =
        NewComment { body: input.body, reply_to_id: input.reply_to_id, trap: input.website };
    let comment = service
        .post(&tenant, &principal, entry_id, SiteChoice::of(site.site.as_deref(), &domain), input)
        .await?;
    // Không `NoStore`: lớp `Idempotency-Key` của core phải giữ được câu trả lời để gửi lại không tạo hai bình luận.
    Ok(Accepted(CommentReceipt { id: comment.id, created_at: comment.created_at }))
}

/// The signed-in person, for the comment box.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MyCommentProfile {
    /// Name shown with the comments you write from now on; `null`: choose one first.
    #[schema(example = "Lan Anh")]
    display_name: Option<String>,
    /// Your account verified a Vietnamese mobile phone number; needed to write comments.
    phone_verified: bool,
    /// You cannot write comments anywhere on the websites of this tenant at the moment.
    blocked: bool,
}

impl From<Me> for MyCommentProfile {
    fn from(me: Me) -> Self {
        MyCommentProfile {
            display_name: me.display_name,
            phone_verified: me.phone_verified,
            blocked: me.blocked,
        }
    }
}

/// See whether you can comment
///
/// Any signed-in person. What the comment box needs: ask for a phone number or a name before the reader writes.
#[endpoint(
    get,
    path = "/public/comments/me",
    signed_in,
    responses(
        (status = 200, description = "Your name and verification.", body = Data<MyCommentProfile>),
        (status = 403, description = "An API key, app or agent; code `engage.comments_person_required`.", body = Problem),
    )
)]
async fn my_profile(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoStore<Data<MyCommentProfile>>, Error> {
    Ok(NoStore(Data { data: service.me(&tenant, &principal).await?.into() }))
}

/// The name to show with your comments.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MyCommentNameRequest {
    /// 1 to 50 characters, with at least one letter or digit.
    #[schema(example = "Lan Anh")]
    display_name: String,
}

/// Choose the name shown with your comments
///
/// Any signed-in person. Comments already written keep the name they were sent with; the next comment under a new name
/// waits for a moderator.
#[endpoint(
    put,
    path = "/public/comments/me",
    signed_in,
    request_body = MyCommentNameRequest,
    responses(
        (status = 200, description = "Your name and verification.", body = Data<MyCommentProfile>),
        (status = 403, description = "An API key, app or agent; code `engage.comments_person_required`.", body = Problem),
        (status = 422, description = "The name is empty, too long or has forbidden characters; see `errors`.", body = Problem),
        (status = 429, description = "Too many changes today; code `engage.too_many_submissions`.", body = Problem),
    )
)]
async fn set_my_name(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<MyCommentNameRequest>,
) -> Result<NoStore<Data<MyCommentProfile>>, Error> {
    let me = service.set_name(&tenant, &principal, &input.display_name).await?;
    Ok(NoStore(Data { data: me.into() }))
}

/// One of your own comments.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MyComment {
    id: Uuid,
    /// Post or page it is under.
    entry_id: Uuid,
    /// `in_review` (a moderator will look at it), `published`, `refused`, or `removed` (taken down for breaking the law:
    /// `basis` says why).
    #[schema(example = "in_review")]
    state: String,
    /// The comment this one answers; `null` for a top-level comment.
    reply_to_id: Option<Uuid>,
    /// Name it was sent with (plain text).
    author_name: String,
    /// Plain text: never insert it as HTML. Empty when `state` is `removed`: the original is kept for the authorities.
    body: String,
    /// Safe HTML built by the server.
    body_html: String,
    /// Why it was taken down; only when `state` is `removed`.
    basis: Option<String>,
    created_at: Timestamp,
    edited_at: Option<Timestamp>,
    /// Version to send in `If-Match` when you change it.
    version: String,
}

impl From<Comment> for MyComment {
    fn from(comment: Comment) -> Self {
        // Không nói "spam": người gửi hàng loạt không cần biết bộ lọc bắt gì.
        let state = match comment.status.as_str() {
            status::PUBLISHED => "published",
            status::REJECTED => "refused",
            status::REMOVED => "removed",
            _ => "in_review",
        };
        // Bản gốc đã gỡ chỉ người có quyền xem: người viết biết bình luận nào bị gỡ và căn cứ, không lấy lại chữ từ đây.
        let body = if state == "removed" { String::new() } else { comment.body };
        MyComment {
            state: state.to_owned(),
            body_html: text::to_html(&body),
            basis: comment.basis.filter(|_| state == "removed"),
            id: comment.id,
            entry_id: comment.entry_id,
            reply_to_id: comment.reply_to_id,
            author_name: comment.author_name,
            body,
            created_at: comment.created_at,
            edited_at: comment.edited_at,
            version: super::http_admin::version(comment.updated_at),
        }
    }
}

/// Which of your comments.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct MineQuery {
    /// Only comments under this post or page.
    entry_id: Option<Uuid>,
}

/// List your own comments
///
/// Any signed-in person. Newest first, in every state except deleted.
#[endpoint(
    get,
    path = "/public/comments/mine",
    signed_in,
    params(MineQuery, PageQuery),
    responses(
        (status = 200, description = "One page of your comments.", body = Page<MyComment>),
        (status = 403, description = "An API key, app or agent; code `engage.comments_person_required`.", body = Problem),
        (status = 422, description = "A page parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn my_comments(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<MineQuery>,
    Query(page): Query<PageQuery>,
) -> Result<NoStore<Page<MyComment>>, Error> {
    let request = PageRequest::try_from(page)?;
    let page = service.mine(&tenant, &principal, query.entry_id, &request).await?;
    Ok(NoStore(page.map(MyComment::from)))
}

/// The new text of your comment.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditCommentRequest {
    /// Plain text, 1 to 3000 characters.
    body: String,
}

/// Change your own comment
///
/// Any signed-in person, for a comment they wrote, in the first 15 minutes, while nobody has reported it or refused it.
/// The new text is checked like a new comment and may wait for a moderator again. Requires `If-Match`.
#[endpoint(
    patch,
    path = "/public/comments/{id}",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of your comment."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; it changed since: `412`.")),
    request_body = EditCommentRequest,
    responses(
        (status = 200, description = "Your comment after the change.", body = Data<MyComment>, etag),
        (status = 403, description = "Code `engage.comments_verification_required`, `engage.commenter_blocked`, `engage.comments_person_required` or `org_frozen`.", body = Problem),
        (status = 404, description = "You have no comment with this id; code `engage.comment_not_found`.", body = Problem),
        (status = 409, description = "Code `engage.comment_not_editable`, `engage.comments_off`, `engage.comments_closed` or `engage.comments_name_required`.", body = Problem),
        (status = 412, description = "The comment changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The text is empty, too long or has forbidden characters; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
        (status = 429, description = "Too many comments and changes; code `engage.too_many_submissions`.", body = Problem),
    )
)]
async fn edit_comment(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<EditCommentRequest>,
) -> Result<Tagged<MyComment>, Error> {
    let expected = if_match.required()?;
    let comment = service.edit(&tenant, &principal, id, &input.body, expected).await?;
    Ok(Tagged { version: comment.updated_at, data: comment.into() })
}

/// Delete your own comment
///
/// Any signed-in person, for a comment they wrote, at any time. Its text and name go away at once; its place stays while
/// it has replies. While a report about it is open, or the law requires to keep it, moderators can still read it.
#[endpoint(
    delete,
    path = "/public/comments/{id}",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of your comment.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "An API key, app or agent; code `engage.comments_person_required`.", body = Problem),
        (status = 404, description = "You have no comment with this id; code `engage.comment_not_found`.", body = Problem),
        (status = 409, description = "It was taken down for breaking the law and must be kept; code `engage.comment_kept_by_law`.", body = Problem),
    )
)]
async fn delete_my_comment(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    service.withdraw(&tenant, &principal, id).await?;
    Ok(NoContent)
}

// ---- báo vi phạm -----------------------------------------------------------------------------------------------

/// Why a comment should be looked at.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReportCommentRequest {
    /// `illegal`, `abuse`, `spam`, `privacy`, `copyright` or `other`.
    #[schema(example = "abuse")]
    reason: String,
    /// More details for the moderator, at most 1000 characters.
    note: Option<String>,
    /// Trap for robots: put this field in the form, hidden from people, and send what it holds. People leave it empty.
    website: Option<String>,
}

/// The answer to a report: always the same.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CommentReportReceipt {
    /// Always `true`.
    received: bool,
}

/// Report a comment
///
/// Everyone, signed in or not, also when the website has comments off. Each person counts once per comment; the answer is
/// the same when you report again. A moderator answers within 48 hours; reports from three different networks hide the comment until then.
#[endpoint(
    post,
    path = "/public/comments/{id}/reports",
    public,
    params(("id" = Uuid, Path, description = "Id of the comment.")),
    request_body = ReportCommentRequest,
    responses(
        (status = 202, description = "Received.", body = Data<CommentReportReceipt>),
        (status = 404, description = "No comment with this id is shown; code `engage.comment_not_found`.", body = Problem),
        (status = 422, description = "The reason is unknown or the note is not valid; see `errors`.", body = Problem),
        (status = 429, description = "Too many reports from this network; code `engage.too_many_submissions`.", body = Problem),
    )
)]
async fn report_comment(
    State(service): State<Arc<Comments>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ReportCommentRequest>,
) -> Result<Accepted<CommentReportReceipt>, Error> {
    let input = NewReport { reason: input.reason, note: input.note, trap: input.website };
    service.report(&tenant, principal.as_ref(), &client, id, input).await?;
    Ok(Accepted(CommentReportReceipt { received: true }))
}
