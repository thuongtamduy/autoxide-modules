//! Kiểu trả ra của phía quản trị, dùng chung cho REST và tool MCP.

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::commenters::Commenter;
use super::entity::{Action, Block, Comment, Report, Thread};
use super::law::Source;
use super::moderation::Verdict;
use super::text;

/// Phiên bản dạng chữ (nội dung `ETag` không ngoặc kép).
pub(crate) fn version(updated_at: Timestamp) -> String {
    autoxide_kernel::version::etag(updated_at).trim_matches('"').to_owned()
}

/// A comment as moderators see it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CommentResponse {
    id: Uuid,
    /// Unit of the organization tree (website) of the post.
    org_id: Uuid,
    /// Post or page it is under.
    entry_id: Uuid,
    /// Top-level comment it is under; `null` for a top-level comment.
    root_id: Option<Uuid>,
    /// Comment it answers; `null` for a top-level comment.
    reply_to_id: Option<Uuid>,
    /// Account that wrote it; `null` once its text was deleted.
    author_id: Option<Uuid>,
    /// Name it was sent with: plain text, escape it when you put it in HTML.
    author_name: String,
    /// The comment as written: plain text, never insert it as HTML.
    body: String,
    /// The comment as readers see it: safe HTML built by the server.
    body_html: String,
    /// `pending`, `published`, `rejected`, `spam`, `removed` (taken down for breaking the law) or `deleted` (by its
    /// author).
    #[schema(example = "pending")]
    status: String,
    /// Why it waits: `first_comment` (first comment of the account, or first under a new name), `links`, `words` (tenant
    /// setting `engage.comments_held_words`) or `reports`.
    held_for: Option<String>,
    /// Replies shown under it.
    reply_count: i32,
    /// Reports and takedown requests waiting for a decision.
    open_reports: i32,
    created_at: Timestamp,
    edited_at: Option<Timestamp>,
    /// When it was taken down.
    removed_at: Option<Timestamp>,
    /// Ground it was taken down for.
    basis: Option<String>,
    /// The law requires to keep it until then; it cannot be deleted before.
    kept_until: Option<Timestamp>,
    /// Version to send in `If-Match`.
    version: String,
}

impl From<Comment> for CommentResponse {
    fn from(comment: Comment) -> Self {
        CommentResponse {
            body_html: text::to_html(&comment.body),
            version: version(comment.updated_at),
            id: comment.id,
            org_id: comment.org_id,
            entry_id: comment.entry_id,
            root_id: comment.root_id,
            reply_to_id: comment.reply_to_id,
            author_id: comment.author_id,
            author_name: comment.author_name,
            body: comment.body,
            status: comment.status,
            held_for: comment.held_for,
            reply_count: comment.reply_count,
            open_reports: comment.open_reports,
            created_at: comment.created_at,
            edited_at: comment.edited_at,
            removed_at: comment.removed_at,
            basis: comment.basis,
            kept_until: comment.kept_until,
        }
    }
}

/// What a moderator decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CommentVerdict {
    Approve,
    Reject,
    Spam,
    TakeDown,
}

impl From<CommentVerdict> for Verdict {
    fn from(name: CommentVerdict) -> Self {
        match name {
            CommentVerdict::Approve => Verdict::Approve,
            CommentVerdict::Reject => Verdict::Reject,
            CommentVerdict::Spam => Verdict::Spam,
            CommentVerdict::TakeDown => Verdict::TakeDown,
        }
    }
}

/// Who asks to take a comment down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TakedownSource {
    Authority,
    SelfFound,
}

impl TakedownSource {
    pub(crate) fn with_urgency(self, urgent: bool) -> Result<Source, Error> {
        match (self, urgent) {
            (TakedownSource::Authority, urgent) => Ok(Source::Authority { urgent }),
            (TakedownSource::SelfFound, false) => Ok(Source::SelfFound),
            (TakedownSource::SelfFound, true) => Err(Error::validation(vec![FieldError::new(
                "urgent",
                "source",
                "can be `true` only for a request of the authorities",
            )])),
        }
    }
}

/// A report or takedown request.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CommentReportResponse {
    id: Uuid,
    /// Unit of the organization tree (website) of the post.
    org_id: Uuid,
    /// Post or page the comment is under.
    entry_id: Uuid,
    comment_id: Uuid,
    /// `user` (a reader), `authority` or `self_found`.
    #[schema(example = "user")]
    source: String,
    urgent: bool,
    /// `illegal`, `abuse`, `spam`, `privacy`, `copyright` or `other`.
    #[schema(example = "abuse")]
    reason: String,
    /// Plain text written by the reporter: escape it when you put it in HTML.
    note: Option<String>,
    /// Document or request of the authorities.
    reference: Option<String>,
    /// Account that reported it, or recorded the request; `null` for a reader who was not signed in.
    reporter_id: Option<Uuid>,
    /// `open`, `upheld` or `dismissed`.
    #[schema(example = "open")]
    status: String,
    received_at: Timestamp,
    /// Legal deadline to answer it.
    due_at: Timestamp,
    /// The deadline passed before it was answered.
    overdue: bool,
    resolved_at: Option<Timestamp>,
    /// Moderator who answered it.
    resolved_by: Option<Uuid>,
}

impl From<Report> for CommentReportResponse {
    fn from(report: Report) -> Self {
        let answered = report.resolved_at.unwrap_or_else(Timestamp::now);
        CommentReportResponse {
            overdue: answered > report.due_at,
            id: report.id,
            org_id: report.org_id,
            entry_id: report.entry_id,
            comment_id: report.comment_id,
            source: report.source,
            urgent: report.urgent,
            reason: report.reason,
            note: report.note,
            reference: report.reference,
            reporter_id: report.reporter_id,
            status: report.status,
            received_at: report.received_at,
            due_at: report.due_at,
            resolved_at: report.resolved_at,
            resolved_by: report.resolved_by,
        }
    }
}

/// A line of the moderation log.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CommentActionResponse {
    id: Uuid,
    /// Unit of the organization tree it happened in.
    org_id: Uuid,
    entry_id: Option<Uuid>,
    comment_id: Option<Uuid>,
    /// Account concerned: the author of the comment, or the blocked account.
    user_id: Option<Uuid>,
    /// Account that did it; `null` for the system.
    actor_id: Option<Uuid>,
    /// `user`, `agent`, `service`, `app`, `support` or `system`.
    actor_kind: String,
    /// `submitted`, `edited`, `approved`, `rejected`, `marked_spam`, `taken_down`, `restored`, `reports_dismissed`,
    /// `hidden_by_reports`, `deleted_by_author`, `deleted`, `blocked`, `unblocked`, `thread_closed` or `thread_opened`.
    #[schema(example = "approved")]
    action: String,
    from_status: Option<String>,
    to_status: Option<String>,
    reason: Option<String>,
    /// Ground a comment was taken down for.
    basis: Option<String>,
    created_at: Timestamp,
}

impl From<Action> for CommentActionResponse {
    fn from(action: Action) -> Self {
        CommentActionResponse {
            id: action.id,
            org_id: action.org_id,
            entry_id: action.entry_id,
            comment_id: action.comment_id,
            user_id: action.user_id,
            actor_id: action.actor_id,
            actor_kind: action.actor_kind,
            action: action.action,
            from_status: action.from_status,
            to_status: action.to_status,
            reason: action.reason,
            basis: action.basis,
            created_at: action.created_at,
        }
    }
}

/// A block of a commenter.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CommentBlockResponse {
    id: Uuid,
    /// Unit of the organization tree where it applies, with every unit below it.
    org_id: Uuid,
    /// The blocked account.
    user_id: Uuid,
    starts_at: Timestamp,
    /// End of the block (excluded); `null`: until it is lifted.
    until: Option<Timestamp>,
    reason: String,
    /// The authorities asked for it.
    by_authority: bool,
    created_by: Option<Uuid>,
    lifted_at: Option<Timestamp>,
    lifted_by: Option<Uuid>,
    lift_reason: Option<String>,
    /// In force now.
    active: bool,
}

impl From<Block> for CommentBlockResponse {
    fn from(block: Block) -> Self {
        CommentBlockResponse {
            active: block.active(Timestamp::now()),
            id: block.id,
            org_id: block.org_id,
            user_id: block.user_id,
            starts_at: block.starts_at,
            until: block.until,
            reason: block.reason,
            by_authority: block.by_authority,
            created_by: block.created_by,
            lifted_at: block.lifted_at,
            lifted_by: block.lifted_by,
            lift_reason: block.lift_reason,
        }
    }
}

/// An account that wrote comments.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CommenterResponse {
    user_id: Uuid,
    /// Name it uses now (plain text).
    display_name: Option<String>,
    /// It verified a Vietnamese mobile phone number.
    phone_verified: bool,
    /// Comments taken down for breaking the law in the last 30 days, on every website of the tenant.
    violations_30_days: i64,
    /// The same in the last 90 days.
    violations_90_days: i64,
    /// The law suggests to block the account (Decree 333/2026/ND-CP, Article 16): you decide.
    block_suggested: bool,
    /// Longest temporary block for it, in days; `null` with `block_suggested`: until you lift it.
    suggested_days: Option<i64>,
    /// Blocks in force in your units.
    blocks: Vec<CommentBlockResponse>,
}

impl From<Commenter> for CommenterResponse {
    fn from(commenter: Commenter) -> Self {
        CommenterResponse {
            user_id: commenter.user_id,
            display_name: commenter.display_name,
            phone_verified: commenter.phone_verified,
            violations_30_days: commenter.violations_30_days,
            violations_90_days: commenter.violations_90_days,
            block_suggested: commenter.suggestion.is_some(),
            suggested_days: commenter.suggestion.and_then(|suggestion| suggestion.days),
            blocks: commenter.blocks.into_iter().map(CommentBlockResponse::from).collect(),
        }
    }
}

/// The comments of a post.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CommentThreadResponse {
    /// Post or page.
    entry_id: Uuid,
    /// Unit of the organization tree (website) of the post.
    org_id: Uuid,
    /// No new comment is taken.
    closed: bool,
    /// The post was deleted: its comments are hidden and will be deleted.
    entry_deleted: bool,
    /// Comments shown, replies included.
    comment_count: i32,
    created_at: Timestamp,
    /// Version to send in `If-Match`.
    version: String,
}

impl From<Thread> for CommentThreadResponse {
    fn from(thread: Thread) -> Self {
        CommentThreadResponse {
            entry_id: thread.entry_id,
            org_id: thread.org_id,
            closed: thread.closed,
            entry_deleted: thread.entry_deleted,
            comment_count: thread.comment_count,
            created_at: thread.created_at,
            version: version(thread.updated_at),
        }
    }
}
