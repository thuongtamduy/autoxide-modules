//! Event của phần bình luận. Chỉ mang ID và trạng thái: chữ của bình luận, tên người viết và ghi chú không ra khỏi bảng
//! của module. Địa chỉ IP và cổng nguồn của request đi kèm event sang nhật ký `audit` của core (luật bắt lưu).

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use super::entity::{Block, Comment, Report, Thread};

/// A comment, as events tell it: ids and status, never its text or the name of its author.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct CommentSnapshot {
    pub id: Uuid,
    /// Post or page it is under.
    pub entry_id: Uuid,
    /// Unit of the organization tree (website) of the post.
    pub org_id: Uuid,
    /// Top-level comment it is under; `null` for a top-level comment.
    pub root_id: Option<Uuid>,
    /// Account that wrote it; `null` once its text was deleted.
    pub author_id: Option<Uuid>,
    /// `pending`, `published`, `rejected`, `spam`, `removed` or `deleted`.
    pub status: String,
}

impl From<&Comment> for CommentSnapshot {
    fn from(comment: &Comment) -> Self {
        CommentSnapshot {
            id: comment.id,
            entry_id: comment.entry_id,
            org_id: comment.org_id,
            root_id: comment.root_id,
            author_id: comment.author_id,
            status: comment.status.clone(),
        }
    }
}

/// Payload of `engage.comment_submitted`: `after` is the new comment.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommentSubmitted(pub Change<CommentSnapshot>);

impl Event for CommentSubmitted {
    const NAME: &'static str = "engage.comment_submitted";
}

/// Payload of `engage.comment_edited`: the comment `before` and `after` its author changed the text.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommentEdited(pub Change<CommentSnapshot>);

impl Event for CommentEdited {
    const NAME: &'static str = "engage.comment_edited";
}

/// Payload of `engage.comment_moderated`: the comment `before` and `after` the decision.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommentModerated(pub Change<CommentSnapshot>);

impl Event for CommentModerated {
    const NAME: &'static str = "engage.comment_moderated";
}

/// Payload of `engage.comment_deleted`: `before` is the comment.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommentDeleted(pub Change<CommentSnapshot>);

impl Event for CommentDeleted {
    const NAME: &'static str = "engage.comment_deleted";
}

/// Payload of `engage.comment_reported`: a report from a reader, or a takedown request, to answer before `due_at`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommentReported {
    pub report_id: Uuid,
    pub comment_id: Uuid,
    pub entry_id: Uuid,
    /// Unit of the organization tree (website) of the post.
    pub org_id: Uuid,
    /// `user`, `authority` or `self_found`.
    pub source: String,
    /// `illegal`, `abuse`, `spam`, `privacy`, `copyright` or `other`.
    pub reason: String,
    /// An urgent request of the authorities.
    pub urgent: bool,
    /// Legal deadline to answer it.
    pub due_at: Timestamp,
}

impl From<&Report> for CommentReported {
    fn from(report: &Report) -> Self {
        CommentReported {
            report_id: report.id,
            comment_id: report.comment_id,
            entry_id: report.entry_id,
            org_id: report.org_id,
            source: report.source.clone(),
            reason: report.reason.clone(),
            urgent: report.urgent,
            due_at: report.due_at,
        }
    }
}

impl Event for CommentReported {
    const NAME: &'static str = "engage.comment_reported";
}

/// A block of a commenter, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommentBlockSnapshot {
    pub id: Uuid,
    /// Account that is blocked.
    pub user_id: Uuid,
    /// Unit of the organization tree where the block applies, with the units below it.
    pub org_id: Uuid,
    /// End of the block; `null`: until it is lifted.
    pub until: Option<Timestamp>,
    /// When it was lifted; `null`: not lifted.
    pub lifted_at: Option<Timestamp>,
}

impl From<&Block> for CommentBlockSnapshot {
    fn from(block: &Block) -> Self {
        CommentBlockSnapshot {
            id: block.id,
            user_id: block.user_id,
            org_id: block.org_id,
            until: block.until,
            lifted_at: block.lifted_at,
        }
    }
}

/// Payload of `engage.commenter_blocked`: `after` is the block.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommenterBlocked(pub Change<CommentBlockSnapshot>);

impl Event for CommenterBlocked {
    const NAME: &'static str = "engage.commenter_blocked";
}

/// Payload of `engage.commenter_unblocked`: the block `before` and `after` it was lifted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommenterUnblocked(pub Change<CommentBlockSnapshot>);

impl Event for CommenterUnblocked {
    const NAME: &'static str = "engage.commenter_unblocked";
}

/// The comments of a post, as events tell them.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommentThreadSnapshot {
    /// Post or page.
    pub entry_id: Uuid,
    /// Unit of the organization tree (website) of the post.
    pub org_id: Uuid,
    /// No new comment is taken.
    pub closed: bool,
}

impl From<&Thread> for CommentThreadSnapshot {
    fn from(thread: &Thread) -> Self {
        CommentThreadSnapshot {
            entry_id: thread.entry_id,
            org_id: thread.org_id,
            closed: thread.closed,
        }
    }
}

/// Payload of `engage.comment_thread_changed`: the comments of a post `before` and `after` they were closed or opened.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CommentThreadChanged(pub Change<CommentThreadSnapshot>);

impl Event for CommentThreadChanged {
    const NAME: &'static str = "engage.comment_thread_changed";
}

pub(crate) fn all() -> [EventInfo; 8] {
    [
        EventInfo::of::<CommentSubmitted>("A reader wrote a comment.").about_unit(),
        EventInfo::of::<CommentEdited>("The author of a comment changed it.").about_unit(),
        EventInfo::of::<CommentModerated>(
            "The status of a comment changed: a moderator decided, or enough reports hid it until one decides.",
        )
        .about_unit(),
        EventInfo::of::<CommentDeleted>(
            "A comment was deleted by its author, or for good by a moderator. Deleting an account deletes its comments too, with \
             only the event `auth.user_deleted`.",
        )
        .about_unit(),
        EventInfo::of::<CommentReported>(
            "A comment was reported, or the authorities asked to take it down: `due_at` is the legal deadline.",
        )
        .about_unit(),
        EventInfo::of::<CommenterBlocked>("An account may not comment any more.").about_unit(),
        EventInfo::of::<CommenterUnblocked>("The block of a commenter was lifted.").about_unit(),
        EventInfo::of::<CommentThreadChanged>("The comments of a post were closed or opened again.")
            .about_unit(),
    ]
}

/// Subject của event về bình luận `id`.
pub(crate) fn subject(id: Uuid) -> Option<String> {
    Some(format!("engage.comment:{id}"))
}

/// Subject của event về tài khoản bình luận `user`.
pub(crate) fn commenter(user: Uuid) -> Option<String> {
    Some(format!("engage.commenter:{user}"))
}

/// Subject của event về luồng bình luận của bài `entry`.
pub(crate) fn thread(entry: Uuid) -> Option<String> {
    Some(format!("engage.comment_thread:{entry}"))
}
