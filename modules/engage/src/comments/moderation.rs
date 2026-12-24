//! Người duyệt: hàng chờ, xem một bình luận, quyết định (cho hiện, từ chối, spam, gỡ vì vi phạm), xoá hẳn, nhật ký.
//!
//! Một lệnh [`Comments::moderate`] cho cả bốn quyết định: quyết định nào cũng đóng luôn mọi báo vi phạm đang chờ của bình
//! luận đó, nên không có việc nào treo sau khi bình luận đã xử lý. Gỡ vì vi phạm (`take_down`) khác từ chối: phải ghi căn
//! cứ, bản gốc bị giữ 24 tháng, và tính vào số lần vi phạm của tài khoản (`commenters.rs`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use super::entity::{Account, Action, Comment, Report, report_status, status};
use super::events::{self, CommentDeleted, CommentModerated, CommentSnapshot};
use super::law::{self, Source};
use super::service::{
    self, Comments, Entry, kept_by_law, lock, log, not_found, peek, resolve_reports,
};
use super::threads::entry_deleted_purge;
use super::writing::refused_until;
use super::{scope, text};
use crate::permissions::{COMMENTS_DELETE, COMMENTS_MODERATE, COMMENTS_READ};

pub(crate) const REASON_MAX: usize = 1000;
pub(crate) const BASIS_MAX: usize = 500;
/// Trường dữ liệu cá nhân ghi vào nhật ký đọc.
const READ_FIELDS: &[&str] = &["body", "author_id", "author_name"];

/// Quyết định của người duyệt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Cho hiện; với bản đã gỡ là khôi phục, với bản đang bị báo là bác báo cáo.
    Approve,
    /// Không cho hiện (hay ẩn đi), không phải vì vi phạm pháp luật.
    Reject,
    Spam,
    /// Gỡ vì vi phạm pháp luật.
    TakeDown,
}

/// Quyết định kèm lý do.
pub(crate) struct Decision {
    pub verdict: Verdict,
    pub reason: Option<String>,
    /// Căn cứ pháp lý hay yêu cầu của cơ quan; bắt buộc khi gỡ.
    pub basis: Option<String>,
}

/// Bộ lọc của danh sách quản trị.
#[derive(Default)]
pub(crate) struct Filter {
    pub status: Option<String>,
    pub entry_id: Option<Uuid>,
    pub author_id: Option<Uuid>,
}

impl Comments {
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: Filter,
        page: &PageRequest,
    ) -> Result<Page<Comment>, Error> {
        const NO_OWNER: Option<Col<Comment, Uuid>> = None;
        let read = tenant.db().read();
        let mut find = read.find::<Comment>().filter(principal.scope(
            &COMMENTS_READ,
            Comment::ORG_ID,
            NO_OWNER,
        )?);
        if let Some(wanted) = filter.status {
            if !status::ALL.contains(&wanted.as_str()) {
                return Err(Error::validation(vec![FieldError::new(
                    "status",
                    "choice",
                    "must be `pending`, `published`, `rejected`, `spam`, `removed` or `deleted`",
                )]));
            }
            find = find.filter(Comment::STATUS.eq(wanted));
        }
        if let Some(entry_id) = filter.entry_id {
            find = find.filter(Comment::ENTRY_ID.eq(entry_id));
        }
        if let Some(author_id) = filter.author_id {
            find = find.filter(Comment::AUTHOR_ID.eq(Some(author_id)));
        }
        let found = find.page(Comment::ID, page).await?;
        let ids: Vec<Uuid> = found.data.iter().map(|comment| comment.id).collect();
        self.note_read(tenant, principal, "engage.comment", &ids, READ_FIELDS).await?;
        Ok(found)
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Comment, Error> {
        let comment = peek(tenant, id).await?;
        let read = tenant.db().read_latest();
        scope::read(principal, &read, comment.org_id, || not_found(id)).await?;
        self.note_read(tenant, principal, "engage.comment", &[id], READ_FIELDS).await?;
        Ok(comment)
    }

    pub(crate) async fn moderate(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        decision: Decision,
        expected: Option<Timestamp>,
    ) -> Result<Comment, Error> {
        let Decision { verdict, reason, basis } = decision;
        let mut problems = Vec::new();
        let reason = text::clean_note("reason", reason.as_deref(), REASON_MAX, &mut problems);
        let basis = text::clean_note("basis", basis.as_deref(), BASIS_MAX, &mut problems);
        if verdict == Verdict::TakeDown && basis.is_none() && problems.is_empty() {
            problems.push(FieldError::new(
                "basis",
                "required",
                "must say which law or request of the authorities the comment is taken down for",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let found = peek(tenant, id).await?;
        let transaction = tenant.db().begin_write().await?;
        let (thread, before) = lock(&transaction, found.entry_id, id).await?;
        scope::duty(principal, &transaction, &COMMENTS_MODERATE, before.org_id, || not_found(id))
            .await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        check_allowed(&before, verdict)?;
        let mut upheld = verdict != Verdict::Approve;
        if before.open_reports > 0 && verdict != Verdict::TakeDown {
            // Yêu cầu gỡ (cơ quan, tự phát hiện) chỉ có hai câu trả lời: gỡ vì vi phạm — có căn cứ, giữ bản gốc, tính vi phạm
            // — hay bác kèm lý do. Từ chối / spam một bình luận đang hiện hay đang chờ sẽ đóng nó mà không để lại dấu vết luật
            // đòi. Bình luận VỐN đã bị từ chối / spam thì giữ nguyên được, và đó là bác yêu cầu: không phải cho quảng cáo hiện
            // ra chỉ để đóng việc.
            let asked = transaction
                .find::<Report>()
                .filter(Report::COMMENT_ID.eq(id))
                .filter(Report::STATUS.eq(report_status::OPEN.to_owned()))
                .filter(Report::SOURCE.ne(Source::User.as_str().to_owned()))
                .exists()
                .await?;
            let hidden = before.is(status::REJECTED) || before.is(status::SPAM);
            if asked && upheld && !hidden {
                return Err(Error::conflict(
                    "engage.comment_takedown_requested",
                    "There is an open request to take this comment down: take it down, or approve it and say why.",
                ));
            }
            if asked && reason.is_none() {
                return Err(Error::validation(vec![FieldError::new(
                    "reason",
                    "required",
                    "must say why the comment is not taken down although there is a request",
                )]));
            }
            upheld = upheld && !asked;
        }
        let now = Timestamp::now();
        let mut after = decided(&before, verdict, basis.clone(), now)?;
        if after.is(status::PUBLISHED) {
            if author_gone(&transaction, &before).await? {
                // Khiếu nại đúng nhưng người viết đã xoá tài khoản: thôi tính là vi phạm, không đưa tên và chữ của họ trở lại
                // website.
                after = Comment {
                    open_reports: 0,
                    removed_at: None,
                    updated_at: now,
                    ..before.clone()
                };
                after.withdraw(now);
            } else if thread.entry_deleted {
                after.purge_at = Some(entry_deleted_purge(&before, now)?);
            }
        } else if thread.entry_deleted && matches!(verdict, Verdict::Reject | Verdict::Spam) {
            // Bài đã xoá: từ chối không kéo dài hạn xoá đã hẹn.
            let refused = after.purge_at;
            let planned = before.purge_at.filter(|_| before.kept_until.is_none());
            let deleted = Some(entry_deleted_purge(&before, now)?);
            after.purge_at = [refused, deleted, planned].into_iter().flatten().min();
        }
        if after.status == before.status && before.open_reports == 0 {
            // Đã đúng trạng thái và không có việc nào chờ: không đổi phiên bản, không event.
            transaction.rollback().await?;
            return Ok(before);
        }
        if before.open_reports > 0 {
            resolve_reports(&transaction, id, upheld, Some(principal.user_id()), now).await?;
        }
        let withdrawn = after.is(status::DELETED);
        if let Some(author) = before.author_id.filter(|_| !withdrawn) {
            trust(&transaction, author, verdict, &before.author_name).await?;
        }
        let after = service::save(&transaction, &before, after).await?;
        let entry = Entry {
            action: if upheld { upholding(verdict) } else { dismissal(&before) },
            from: Some(&before.status),
            to: Some(&after.status),
            reason,
            basis,
        };
        log(&transaction, tenant, Some(principal), &before, entry).await?;
        let event = CommentModerated(Change::updated(
            CommentSnapshot::from(&before),
            CommentSnapshot::from(&after),
        ));
        self.record(&transaction, tenant, Actor::from(principal), events::subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(comment_id = %id, from = %before.status, to = %after.status, "comment moderated");
        Ok(after)
    }

    /// Xoá hẳn. Nhật ký duyệt và báo vi phạm đã xử lý ở lại tới hết hạn giữ của chúng.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let found = peek(tenant, id).await?;
        let transaction = tenant.db().begin_write().await?;
        let (_, before) = lock(&transaction, found.entry_id, id).await?;
        scope::write(principal, &transaction, &COMMENTS_DELETE, before.org_id, || not_found(id))
            .await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        let now = Timestamp::now();
        if before.is(status::REMOVED) || before.kept(now) {
            return Err(kept_by_law());
        }
        if before.open_reports > 0 {
            return Err(Error::conflict(
                "engage.comment_has_open_reports",
                "Decide on the open reports of this comment before you delete it.",
            ));
        }
        let entry = Entry { action: "deleted", from: Some(&before.status), ..Entry::default() };
        log(&transaction, tenant, Some(principal), &before, entry).await?;
        // Còn trả lời bám vào thì chỉ bỏ chữ và người viết, chỗ của nó trong luồng ở lại.
        let has_replies =
            transaction.find::<Comment>().filter(Comment::ROOT_ID.eq(Some(id))).exists().await?;
        if has_replies {
            let mut after = Comment { updated_at: now, ..before.clone() };
            after.wipe(now);
            service::save(&transaction, &before, after).await?;
        } else {
            let shown = -i32::from(before.is(status::PUBLISHED));
            transaction.delete::<Comment>().filter(Comment::ID.eq(id)).exec().await?;
            service::count(&transaction, before.entry_id, before.root_id, shown).await?;
        }
        let event = CommentDeleted(Change::deleted(CommentSnapshot::from(&before)));
        self.record(&transaction, tenant, Actor::from(principal), events::subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(comment_id = %id, "comment deleted for good");
        Ok(())
    }

    /// Nhật ký duyệt trong phạm vi đọc, lọc theo bình luận hay tài khoản.
    pub(crate) async fn actions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        comment_id: Option<Uuid>,
        user_id: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Action>, Error> {
        const NO_OWNER: Option<Col<Action, Uuid>> = None;
        let read = tenant.db().read();
        let mut find = read.find::<Action>().filter(principal.scope(
            &COMMENTS_READ,
            Action::ORG_ID,
            NO_OWNER,
        )?);
        if comment_id.is_some() {
            find = find.filter(Action::COMMENT_ID.eq(comment_id));
        }
        if user_id.is_some() {
            find = find.filter(Action::USER_ID.eq(user_id));
        }
        find.page(Action::ID, page).await
    }
}

/// Bản đã gỡ chỉ ra khỏi trạng thái đó bằng khôi phục; bản người viết đã xoá chỉ còn việc đóng báo vi phạm.
fn check_allowed(before: &Comment, verdict: Verdict) -> Result<(), Error> {
    if !before.has_text() {
        return Err(Error::conflict(
            "engage.comment_text_deleted",
            "The text of this comment was deleted: there is nothing left to decide.",
        ));
    }
    if before.is(status::REMOVED) && matches!(verdict, Verdict::Reject | Verdict::Spam) {
        return Err(kept_by_law());
    }
    if before.is(status::DELETED) && before.open_reports == 0 {
        return Err(Error::conflict(
            "engage.comment_deleted_by_author",
            "The author deleted this comment and no report is open: there is nothing left to decide.",
        ));
    }
    Ok(())
}

/// Tài khoản của người viết đã bị xoá chưa (dòng tài khoản mất hay chỉ còn dấu, `privacy.rs`).
async fn author_gone(transaction: &TenantTx, comment: &Comment) -> Result<bool, Error> {
    let Some(author) = comment.author_id else { return Ok(true) };
    let present = transaction
        .find::<Account>()
        .filter(Account::USER_ID.eq(author))
        .filter(Account::FORGOTTEN_AT.is_null())
        // Ai từng đăng cũng có tên: dòng không tên là dòng mới dựng, không phải tài khoản đã viết bình luận này.
        .filter(Account::DISPLAY_NAME.is_not_null())
        // Khoá dòng: việc xoá tài khoản chạy cùng lúc phải chờ quyết định này ghi xong rồi mới quét bình luận, nếu không nó
        // không thấy bản vừa khôi phục và tên người đã xoá hiện lại.
        .for_update()
        .one()
        .await?;
    Ok(present.is_none())
}

/// Bình luận sau quyết định.
fn decided(
    before: &Comment,
    verdict: Verdict,
    basis: Option<String>,
    now: Timestamp,
) -> Result<Comment, Error> {
    let mut after = Comment { held_for: None, open_reports: 0, updated_at: now, ..before.clone() };
    if verdict == Verdict::TakeDown {
        let kept = law::kept_until(now)?;
        status::REMOVED.clone_into(&mut after.status);
        // Đã gỡ rồi mà có thêm yêu cầu: giữ lần gỡ đầu, một bình luận chỉ tính một lần vi phạm.
        after.removed_at = before.removed_at.or(Some(now));
        after.basis = basis;
        after.kept_until = Some(kept);
        after.purge_at = Some(kept);
        return Ok(after);
    }
    if before.is(status::DELETED) {
        // Người viết đã xoá, chữ chỉ ở lại chờ quyết định này.
        after.withdraw(now);
        return Ok(after);
    }
    let state = match verdict {
        Verdict::Approve => status::PUBLISHED,
        Verdict::Reject => status::REJECTED,
        Verdict::Spam | Verdict::TakeDown => status::SPAM,
    };
    state.clone_into(&mut after.status);
    if verdict == Verdict::Approve {
        after.reports_cleared = before.reports_cleared || before.open_reports > 0;
        after.removed_at = None;
        after.basis = None;
        after.purge_at = None;
    } else {
        let refused = refused_until(now)?;
        after.purge_at = Some(before.kept_until.map_or(refused, |kept| Ord::max(kept, refused)));
    }
    Ok(after)
}

/// Được duyệt thì các bình luận sau dưới cùng tên khỏi chờ; spam hay vi phạm thì chờ lại từ đầu. Từ chối thường không đổi
/// gì: lạc đề một lần không phải lý do mất lòng tin.
async fn trust(
    transaction: &TenantTx,
    author: Uuid,
    verdict: Verdict,
    name: &str,
) -> Result<(), Error> {
    let approved = match verdict {
        Verdict::Approve => Some(name.to_owned()),
        Verdict::Spam | Verdict::TakeDown => None,
        Verdict::Reject => return Ok(()),
    };
    // Chỉ sửa dòng đang có: tài khoản đã xoá thì không dựng lại dòng nào cho nó.
    transaction
        .update::<Account>()
        .set(Account::APPROVED_NAME, approved)
        .set(Account::UPDATED_AT, Timestamp::now())
        .filter(Account::USER_ID.eq(author))
        .filter(Account::FORGOTTEN_AT.is_null())
        .exec()
        .await?;
    Ok(())
}

/// Quyết định đóng việc mà không coi là vi phạm: cho hiện, khôi phục, hay bác báo cáo / yêu cầu gỡ.
fn dismissal(before: &Comment) -> &'static str {
    if before.is(status::REMOVED) {
        "restored"
    } else if before.open_reports > 0 {
        "reports_dismissed"
    } else {
        "approved"
    }
}

fn upholding(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Approve => "approved",
        Verdict::Reject => "rejected",
        Verdict::Spam => "marked_spam",
        Verdict::TakeDown => "taken_down",
    }
}
