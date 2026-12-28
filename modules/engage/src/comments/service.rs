//! Phần chung của mọi việc trên bình luận: khoá luồng, ghi một bình luận kèm số đếm, nhật ký duyệt, đóng báo vi phạm.
//!
//! Khoá: mọi lệnh ghi vào bình luận của một bài khoá dòng luồng (`engage_comment_thread`) TRƯỚC, rồi mới tới tài khoản,
//! bình luận, báo vi phạm. Nhờ đó số đếm (`comment_count`, `reply_count`, `open_reports`) đọc rồi ghi lại vẫn đúng khi
//! nhiều người ghi cùng lúc, và hai lệnh không khoá chéo nhau.

use std::sync::Arc;

use autoxide_kernel::access::{AccountVerification, Principal};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, Outbox};
use autoxide_kernel::privacy::SensitiveReads;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{TenantContext, TenantSettings};
use autoxide_kernel::time::Timestamp;
use content::api::Content;
use uuid::Uuid;

use super::entity::{Action, Comment, Report, Thread, report_status, status};
use crate::row_version::next_version;
use crate::switches::{Part, Switches};

/// Mọi việc của phần bình luận; mỗi nhóm việc một file `impl` (`writing.rs`, `reading.rs`, `moderation.rs`…).
pub(crate) struct Comments {
    pub(super) outbox: Outbox,
    pub(super) content: Arc<dyn Content>,
    /// Tài khoản đã xác thực số điện thoại chưa (module `auth` trả lời).
    pub(super) verification: Arc<dyn AccountVerification>,
    pub(super) settings: Option<Arc<dyn TenantSettings>>,
    pub(super) switches: Switches,
    pub(super) secret: Arc<SecretKey>,
    pub(super) reads: SensitiveReads,
}

/// Một dòng nhật ký duyệt trước khi ghi.
#[derive(Default)]
pub(super) struct Entry<'a> {
    pub action: &'static str,
    pub from: Option<&'a str>,
    pub to: Option<&'a str>,
    pub reason: Option<String>,
    pub basis: Option<String>,
}

impl Comments {
    pub(crate) fn new(
        outbox: Outbox,
        content: Arc<dyn Content>,
        verification: Arc<dyn AccountVerification>,
        settings: Option<Arc<dyn TenantSettings>>,
        secret: Arc<SecretKey>,
        reads: SensitiveReads,
    ) -> Self {
        Comments {
            outbox,
            content,
            verification,
            switches: Switches::new(settings.clone()),
            settings,
            secret,
            reads,
        }
    }

    /// Ghi vào nhật ký kiểm toán rằng `principal` vừa xem dữ liệu cá nhân ở các dòng `ids` loại `kind`. Ghi hỏng thì lệnh đọc hỏng.
    pub(super) async fn note_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        ids: &[Uuid],
        fields: &[&str],
    ) -> Result<(), Error> {
        self.reads.record(tenant, principal, "engage", kind, ids, fields).await
    }

    /// 409 khi khách chưa bật bình luận. Chỉ hỏi khi có người muốn ĐĂNG chữ mới; báo vi phạm, xoá, duyệt luôn chạy.
    pub(super) async fn ensure_on(&self, tenant: &TenantContext) -> Result<(), Error> {
        if self.switches.is_on(tenant, Part::Comments).await? {
            return Ok(());
        }
        Err(Error::conflict("engage.comments_off", "Comments are turned off on this website."))
    }

    pub(super) async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        subject: Option<String>,
        event: &E,
    ) -> Result<(), Error> {
        self.outbox.record(transaction, tenant, actor, subject, event).await
    }
}

/// Bình luận `id`, đọc để biết nó thuộc bài nào trước khi khoá.
pub(super) async fn peek(tenant: &TenantContext, id: Uuid) -> Result<Comment, Error> {
    tenant
        .db()
        .read_latest()
        .find::<Comment>()
        .filter(Comment::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| not_found(id))
}

/// Khoá luồng của bài `entry_id`.
pub(super) async fn lock_thread(
    transaction: &TenantTx,
    entry_id: Uuid,
) -> Result<Option<Thread>, Error> {
    transaction.find::<Thread>().filter(Thread::ENTRY_ID.eq(entry_id)).for_update().one().await
}

/// Khoá luồng rồi khoá bình luận `id` của bài `entry_id`.
pub(super) async fn lock(
    transaction: &TenantTx,
    entry_id: Uuid,
    id: Uuid,
) -> Result<(Thread, Comment), Error> {
    let thread = lock_thread(transaction, entry_id).await?.ok_or_else(|| not_found(id))?;
    let comment = transaction
        .find::<Comment>()
        .filter(Comment::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| not_found(id))?;
    Ok((thread, comment))
}

/// Ghi `after` đè `before` (đang giữ khoá luồng) và chỉnh các số đếm phụ thuộc. Trả dòng đã ghi (`listed` do hàm này
/// tính).
pub(super) async fn save(
    transaction: &TenantTx,
    before: &Comment,
    mut after: Comment,
) -> Result<Comment, Error> {
    after.listed = is_listed(&after);
    // Phiên bản luôn tăng, kể cả khi hai lần ghi rơi vào cùng một micro giây hay đồng hồ lùi: `If-Match` cũ không khớp nữa.
    after.updated_at = after.updated_at.max(next_version(before.updated_at));
    transaction
        .update::<Comment>()
        .set(Comment::AUTHOR_ID, after.author_id)
        .set(Comment::AUTHOR_NAME, after.author_name.clone())
        .set(Comment::AUTHOR_FORGOTTEN_AT, after.author_forgotten_at)
        .set(Comment::WITHDRAWN_AT, after.withdrawn_at)
        .set(Comment::BODY, after.body.clone())
        .set(Comment::STATUS, after.status.clone())
        .set(Comment::LISTED, after.listed)
        .set(Comment::HELD_FOR, after.held_for.clone())
        .set(Comment::OPEN_REPORTS, after.open_reports)
        .set(Comment::REPORTS_CLEARED, after.reports_cleared)
        .set(Comment::EDITED_AT, after.edited_at)
        .set(Comment::REMOVED_AT, after.removed_at)
        .set(Comment::BASIS, after.basis.clone())
        .set(Comment::KEPT_UNTIL, after.kept_until)
        .set(Comment::PURGE_AT, after.purge_at)
        .set(Comment::UPDATED_AT, after.updated_at)
        .filter(Comment::ID.eq(after.id))
        .exec()
        .await?;
    let shown = i32::from(after.is(status::PUBLISHED)) - i32::from(before.is(status::PUBLISHED));
    count(transaction, after.entry_id, after.root_id, shown).await?;
    Ok(after)
}

/// Thêm bình luận mới (đang giữ khoá luồng).
pub(super) async fn insert(transaction: &TenantTx, comment: &Comment) -> Result<(), Error> {
    transaction.insert(comment.clone()).exec().await?;
    let shown = i32::from(comment.is(status::PUBLISHED));
    count(transaction, comment.entry_id, comment.root_id, shown).await
}

/// Có thêm (`shown` = 1) hay bớt (−1) một bình luận đang hiện.
pub(super) async fn count(
    transaction: &TenantTx,
    entry_id: Uuid,
    root_id: Option<Uuid>,
    shown: i32,
) -> Result<(), Error> {
    if shown == 0 {
        return Ok(());
    }
    // `set_expr` chứ không `adjust`: số đếm chỉ để hiện, không có trần nào phải từ chối.
    transaction
        .update::<Thread>()
        .set_expr(
            Thread::COMMENT_COUNT,
            Thread::COMMENT_COUNT.expr() + autoxide_kernel::db::Expr::value(shown),
        )
        .filter(Thread::ENTRY_ID.eq(entry_id))
        .exec()
        .await?;
    let Some(root_id) = root_id else { return Ok(()) };
    let Some(mut root) =
        transaction.find::<Comment>().filter(Comment::ID.eq(root_id)).for_update().one().await?
    else {
        return Ok(());
    };
    root.reply_count = root.reply_count.saturating_add(shown).max(0);
    transaction
        .update::<Comment>()
        .set(Comment::REPLY_COUNT, root.reply_count)
        // Gốc không còn hiện mà còn trả lời đang hiện thì ở lại làm chỗ giữ của luồng.
        .set(Comment::LISTED, is_listed(&root))
        .filter(Comment::ID.eq(root_id))
        .exec()
        .await?;
    Ok(())
}

fn is_listed(comment: &Comment) -> bool {
    comment.is(status::PUBLISHED) || (comment.root_id.is_none() && comment.reply_count > 0)
}

/// Ghi một dòng nhật ký duyệt về `comment`. `principal`: `None` là hệ thống.
pub(super) async fn log(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: Option<&Principal>,
    comment: &Comment,
    entry: Entry<'_>,
) -> Result<(), Error> {
    transaction
        .insert(Action {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: comment.org_id,
            entry_id: Some(comment.entry_id),
            comment_id: Some(comment.id),
            user_id: comment.author_id,
            actor_id: principal.map(Principal::user_id),
            actor_kind: actor_kind(principal),
            action: entry.action.to_owned(),
            from_status: entry.from.map(str::to_owned),
            to_status: entry.to.map(str::to_owned),
            reason: entry.reason,
            basis: entry.basis,
            created_at: Timestamp::now(),
        })
        .exec()
        .await?;
    Ok(())
}

pub(super) fn actor_kind(principal: Option<&Principal>) -> String {
    principal
        .map_or("system", |principal| modules_common::caller::kind(principal).as_str())
        .to_owned()
}

pub(super) fn actor(principal: Option<&Principal>) -> Actor {
    principal.map_or_else(Actor::system, Actor::from)
}

/// Đóng mọi báo vi phạm đang chờ của bình luận. Trả số việc đã đóng.
pub(super) async fn resolve_reports(
    transaction: &TenantTx,
    comment_id: Uuid,
    upheld: bool,
    by: Option<Uuid>,
    now: Timestamp,
) -> Result<u64, Error> {
    let result = if upheld { report_status::UPHELD } else { report_status::DISMISSED };
    transaction
        .update::<Report>()
        .set(Report::STATUS, result.to_owned())
        .set(Report::RESOLVED_AT, Some(now))
        .set(Report::RESOLVED_BY, by)
        // Dấu băm người báo chỉ để tính mỗi người một lần khi việc còn mở: xong thì bỏ.
        .set(Report::REPORTER_KEY, None)
        .set(Report::NETWORK_KEY, None)
        .filter(Report::COMMENT_ID.eq(comment_id))
        .filter(Report::STATUS.eq(report_status::OPEN.to_owned()))
        .exec()
        .await
}

pub(super) fn not_found(id: Uuid) -> Error {
    Error::not_found("engage.comment_not_found", "There is no comment `{id}`.").with_param("id", id)
}

pub(super) fn entry_not_found(id: Uuid) -> Error {
    Error::not_found(
        "engage.comment_entry_not_found",
        "There is no published post or page `{id}` on this website.",
    )
    .with_param("id", id)
}

pub(super) fn kept_by_law() -> Error {
    Error::conflict(
        "engage.comment_kept_by_law",
        "This comment was taken down for breaking the law: its original must be kept until the retention period ends.",
    )
}
