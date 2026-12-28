//! Người đọc viết, sửa, xoá bình luận của chính mình.
//!
//! Điều kiện để ĐĂNG chữ (viết, trả lời, sửa), theo thứ tự: là người đăng nhập bằng phiên của mình → khách bật bình luận →
//! chữ hợp lệ → tài khoản tự xác thực số di động Việt Nam → có tên hiển thị → không bị chặn → bài đang đăng, luồng còn mở.
//! Tài khoản đã xoá, chặn, đóng luồng kiểm TRONG transaction (dòng đã khoá) nên không lọt khi vừa đổi; xác thực số hỏi `auth` ngay
//! trước đó (dữ liệu của module khác, không khoá được).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::version;
use content::api::SiteChoice;
use uuid::Uuid;

use super::accounts::{lock_account, verification_required};
use super::entity::{Account, Block, Comment, Thread, held, status};
use super::events::{self, CommentDeleted, CommentEdited, CommentSnapshot, CommentSubmitted};
use super::service::{
    self, Comments, Entry, entry_not_found, kept_by_law, lock, lock_thread, log, not_found, peek,
};
use super::{law, scope, settings, text};
use crate::limits;

/// Số lần gửi hay sửa bình luận mỗi giờ của một tài khoản.
const POSTS_PER_HOUR: u32 = 20;
/// Sửa được trong chừng này phút sau khi gửi.
const EDIT_MINUTES: i64 = 15;
/// Gửi lại đúng chữ cũ dưới cùng bài trong khoảng này là gửi trùng.
const DUPLICATE_HOURS: i64 = 24;
/// So với chừng này bình luận gần nhất của người viết dưới bài (trần gửi mỗi giờ giữ con số thật nhỏ hơn nhiều).
const DUPLICATE_SCAN: u64 = 50;

/// Bình luận mới, như người đọc gửi.
pub(crate) struct NewComment {
    pub body: String,
    pub reply_to_id: Option<Uuid>,
    /// Ô bẫy ẩn: người thật để trống.
    pub trap: Option<String>,
}

impl Comments {
    /// Gửi một bình luận hay trả lời. Trả bình luận đã lưu; bên gọi KHÔNG nói cho người gửi biết nó hiện, chờ hay bị coi
    /// là spam.
    pub(crate) async fn post(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        site: SiteChoice<'_>,
        input: NewComment,
    ) -> Result<Comment, Error> {
        let user = scope::person(principal)?;
        self.ensure_on(tenant).await?;
        let body = checked_body(&input.body)?;
        self.ready(tenant, user).await?;
        self.live_entry(tenant, entry_id, site).await?;
        let words = settings::held_words(self.settings.as_deref(), tenant).await?;
        self.count_post(tenant, user).await?;
        self.ensure_thread(tenant, entry_id).await?;

        let transaction = tenant.db().begin_write().await?;
        let thread =
            lock_thread(&transaction, entry_id).await?.ok_or_else(|| entry_not_found(entry_id))?;
        let (account, name) = admit(&transaction, tenant, &thread, user).await?;
        let root_id = match input.reply_to_id {
            Some(target) => Some(reply_root(&transaction, entry_id, target).await?),
            None => None,
        };
        ensure_new(&transaction, entry_id, user, &body).await?;
        let now = Timestamp::now();
        let trapped = input.trap.is_some_and(|trap| !trap.trim().is_empty());
        let held_for = if trapped { None } else { hold(&body, &name, &account, &words) };
        let state = match (trapped, held_for) {
            (true, _) => status::SPAM,
            (false, Some(_)) => status::PENDING,
            (false, None) => status::PUBLISHED,
        };
        let comment = Comment {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: thread.org_id,
            entry_id,
            root_id,
            reply_to_id: input.reply_to_id,
            author_id: Some(user),
            author_name: name,
            author_forgotten_at: None,
            withdrawn_at: None,
            body,
            status: state.to_owned(),
            listed: state == status::PUBLISHED,
            held_for: held_for.map(str::to_owned),
            reply_count: 0,
            open_reports: 0,
            reports_cleared: false,
            edited_at: None,
            removed_at: None,
            basis: None,
            kept_until: None,
            purge_at: if trapped { Some(refused_until(now)?) } else { None },
            created_at: now,
            updated_at: now,
        };
        service::insert(&transaction, &comment).await?;
        let entry = Entry { action: "submitted", to: Some(state), ..Entry::default() };
        log(&transaction, tenant, Some(principal), &comment, entry).await?;
        let event = CommentSubmitted(Change::created(CommentSnapshot::from(&comment)));
        self.record(
            &transaction,
            tenant,
            Actor::from(principal),
            events::subject(comment.id),
            &event,
        )
        .await?;
        transaction.commit().await?;
        Ok(comment)
    }

    /// Người viết sửa chữ trong [`EDIT_MINUTES`] phút. Chữ mới qua lại mọi bước xét như bình luận mới, nên không thể gửi
    /// chữ sạch để được hiện rồi đổi thành quảng cáo.
    pub(crate) async fn edit(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        raw: &str,
        expected: Option<Timestamp>,
    ) -> Result<Comment, Error> {
        let user = scope::person(principal)?;
        self.ensure_on(tenant).await?;
        let body = checked_body(raw)?;
        let found = peek(tenant, id).await?;
        // Bình luận của người khác: báo như không có, kể cả khi nó đang chờ duyệt.
        if found.author_id != Some(user) {
            return Err(not_found(id));
        }
        self.ready(tenant, user).await?;
        let words = settings::held_words(self.settings.as_deref(), tenant).await?;
        self.count_post(tenant, user).await?;

        let transaction = tenant.db().begin_write().await?;
        let (thread, before) = lock(&transaction, found.entry_id, id).await?;
        if before.author_id != Some(user) || before.is(status::DELETED) {
            return Err(not_found(id));
        }
        let (account, _) = admit(&transaction, tenant, &thread, user).await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        let now = Timestamp::now();
        // Bài bị coi là spam cũng nhận sửa (và vẫn là spam): từ chối thì người gửi biết bộ lọc đã bắt được mình.
        let spam = before.is(status::SPAM);
        let open = before.is(status::PENDING) || before.is(status::PUBLISHED) || spam;
        let last = law::after(before.created_at, Duration::from_mins(EDIT_MINUTES))?;
        // Đang bị báo vi phạm (hay từng bị gỡ rồi khôi phục): chữ là thứ người duyệt đang xem, không cho đổi.
        if !open || now > last || before.open_reports > 0 || before.kept_until.is_some() {
            return Err(Error::conflict(
                "engage.comment_not_editable",
                "A comment can be changed only in the first {minutes} minutes, while nobody has reported it or refused it.",
            )
            .with_param("minutes", EDIT_MINUTES));
        }
        if before.body == body {
            transaction.rollback().await?;
            return Ok(before);
        }
        let held_for = hold(&body, &before.author_name, &account, &words).filter(|_| !spam);
        let state = match held_for {
            _ if spam => status::SPAM,
            Some(_) => status::PENDING,
            None => status::PUBLISHED,
        };
        let after = Comment {
            body,
            status: state.to_owned(),
            held_for: held_for.map(str::to_owned),
            // Chữ mới thì người duyệt chưa xem: báo vi phạm lại tự ẩn được.
            reports_cleared: false,
            edited_at: Some(now),
            updated_at: now,
            ..before.clone()
        };
        let after = service::save(&transaction, &before, after).await?;
        let entry = Entry {
            action: "edited",
            from: Some(&before.status),
            to: Some(state),
            ..Entry::default()
        };
        log(&transaction, tenant, Some(principal), &after, entry).await?;
        let event = CommentEdited(Change::updated(
            CommentSnapshot::from(&before),
            CommentSnapshot::from(&after),
        ));
        self.record(&transaction, tenant, Actor::from(principal), events::subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Người viết xoá bình luận của mình: luôn được, kể cả khi khách tắt bình luận hay tài khoản đang bị chặn. Riêng bản đã
    /// gỡ vì vi phạm thì luật bắt giữ (409).
    pub(crate) async fn withdraw(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let user = scope::person(principal)?;
        let found = peek(tenant, id).await?;
        if found.author_id != Some(user) {
            return Err(not_found(id));
        }
        let transaction = tenant.db().begin_write().await?;
        let (_, before) = lock(&transaction, found.entry_id, id).await?;
        if before.author_id != Some(user) || before.is(status::DELETED) {
            return Err(not_found(id));
        }
        if before.is(status::REMOVED) {
            return Err(kept_by_law());
        }
        self.withdraw_locked(&transaction, tenant, Some(principal), &before).await?;
        transaction.commit().await
    }

    /// Xoá theo ý người viết (hay vì tài khoản bị xoá) một bình luận đã khoá.
    pub(super) async fn withdraw_locked(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: Option<&Principal>,
        before: &Comment,
    ) -> Result<(), Error> {
        withdraw_comment(transaction, tenant, principal, before, None).await?;
        let event = CommentDeleted(Change::deleted(CommentSnapshot::from(before)));
        self.record(
            transaction,
            tenant,
            service::actor(principal),
            events::subject(before.id),
            &event,
        )
        .await
    }

    /// Bình luận của chính người gọi, mới nhất trước, ở mọi trạng thái trừ đã xoá.
    pub(crate) async fn mine(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Comment>, Error> {
        let user = scope::person(principal)?;
        // `read_latest`: vừa gửi xong là website hỏi lại ngay.
        let read = tenant.db().read_latest();
        let mut find = read
            .find::<Comment>()
            .filter(Comment::AUTHOR_ID.eq(Some(user)))
            .filter(Comment::STATUS.ne(status::DELETED.to_owned()));
        if let Some(entry_id) = entry_id {
            find = find.filter(Comment::ENTRY_ID.eq(entry_id));
        }
        find.page(Comment::ID, page).await
    }

    /// Kiểm sớm tài khoản trước khi tính một lượt gửi; [`admit`] kiểm lại trong transaction.
    async fn ready(&self, tenant: &TenantContext, user: Uuid) -> Result<(), Error> {
        let account = tenant
            .db()
            .read_latest()
            .find::<Account>()
            .filter(Account::USER_ID.eq(user))
            .one()
            .await?;
        if !self.phone_verified(tenant, user).await? {
            return Err(verification_required());
        }
        // `auth` xoá số cùng lúc với tài khoản. Còn số thì tài khoản còn sống, và dấu "đã xoá" là của tài khoản cùng ID ở khách khác (hai khách vừa
        // gộp): đặt lại tên là gỡ được (`accounts.rs`).
        shown_name(account.filter(|account| account.forgotten_at.is_none()).as_ref()).map(drop)
    }

    async fn count_post(&self, tenant: &TenantContext, user: Uuid) -> Result<(), Error> {
        let hour = Duration::from_hours(1);
        limits::check(tenant, &format!("comments.post:{user}"), POSTS_PER_HOUR, hour).await
    }
}

/// Phần chỉ cần database của khách (dùng cả khi module tắt). `forgotten_at`: vì tài khoản của người viết đã bị xoá.
pub(super) async fn withdraw_comment(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: Option<&Principal>,
    before: &Comment,
    forgotten_at: Option<Timestamp>,
) -> Result<(), Error> {
    let now = Timestamp::now();
    let entry = Entry {
        action: BY_AUTHOR,
        from: Some(&before.status),
        to: Some(status::DELETED),
        ..Entry::default()
    };
    // Nhật ký ghi theo dòng CŨ: sau đó chữ và người viết có thể đã bỏ.
    log(transaction, tenant, principal, before, entry).await?;
    let mut after =
        Comment { author_forgotten_at: forgotten_at, updated_at: now, ..before.clone() };
    after.withdraw(now);
    service::save(transaction, before, after).await.map(drop)
}

/// Dòng nhật ký khi người viết tự xoá, hay (máy ghi) khi tài khoản của họ bị xoá.
pub(super) const BY_AUTHOR: &str = "deleted_by_author";

fn checked_body(raw: &str) -> Result<String, Error> {
    let mut problems: Vec<FieldError> = Vec::new();
    let body = text::clean_body(raw, &mut problems);
    if problems.is_empty() { Ok(body) } else { Err(Error::validation(problems)) }
}

/// Tên hiển thị của tài khoản; chưa chọn, hay tài khoản đã bị xoá, thì lỗi nói cần làm gì.
fn shown_name(account: Option<&Account>) -> Result<String, Error> {
    if account.is_some_and(|account| account.forgotten_at.is_some()) {
        return Err(verification_required());
    }
    account.and_then(|account| account.display_name.clone()).ok_or_else(|| {
        Error::conflict(
            "engage.comments_name_required",
            "Choose the name to show with your comments first.",
        )
    })
}

/// Trong transaction, đã khoá luồng: người này được đăng chữ vào luồng này không. Trả tài khoản (đã khoá) và tên hiển thị.
async fn admit(
    transaction: &TenantTx,
    tenant: &TenantContext,
    thread: &Thread,
    user: Uuid,
) -> Result<(Account, String), Error> {
    if thread.closed || thread.entry_deleted {
        return Err(Error::conflict(
            "engage.comments_closed",
            "This post does not take new comments.",
        ));
    }
    // Nút (website) đang khoá không nhận gì mới (`org_frozen`), như mọi lệnh ghi của người quản lý.
    OrgTree::ensure_writable(transaction, tenant.id(), OrgId::from_uuid(thread.org_id)).await?;
    let account = lock_account(transaction, tenant, user).await?;
    let name = shown_name(Some(&account))?;
    let units = scope::chain(transaction, tenant, thread.org_id).await?;
    let now = Timestamp::now();
    let blocks = transaction
        .find::<Block>()
        .filter(Block::USER_ID.eq(user))
        .filter(Block::ORG_ID.is_in(units))
        .filter(Block::LIFTED_AT.is_null())
        .all()
        .await?;
    if blocks.iter().any(|block| block.active(now)) {
        return Err(Error::forbidden(
            "engage.commenter_blocked",
            "Your account cannot write comments on this website at the moment.",
        ));
    }
    Ok((account, name))
}

/// Gốc của luồng khi trả lời bình luận `target`: phải là bình luận đang hiện dưới cùng bài.
async fn reply_root(transaction: &TenantTx, entry_id: Uuid, target: Uuid) -> Result<Uuid, Error> {
    let found = transaction
        .find::<Comment>()
        .filter(Comment::ID.eq(target))
        .filter(Comment::ENTRY_ID.eq(entry_id))
        .one()
        .await?
        .filter(|comment| comment.is(status::PUBLISHED));
    // Chưa hiện, đã gỡ hay của bài khác: cùng một câu trả lời như không có.
    let found = found.ok_or_else(|| not_found(target))?;
    Ok(found.root_id.unwrap_or(found.id))
}

/// Đang giữ khoá luồng nên hai lần bấm gửi cùng lúc không cùng lọt.
async fn ensure_new(
    transaction: &TenantTx,
    entry_id: Uuid,
    user: Uuid,
    body: &str,
) -> Result<(), Error> {
    let since = law::before(Timestamp::now(), Duration::from_hours(DUPLICATE_HOURS))?;
    let recent = transaction
        .find::<Comment>()
        .filter(
            Cond::all()
                .with(Comment::AUTHOR_ID.eq(Some(user)))
                .with(Comment::ENTRY_ID.eq(entry_id)),
        )
        .filter(Comment::CREATED_AT.gt(since))
        .order_desc(Comment::ID)
        .limit(DUPLICATE_SCAN)
        .all()
        .await?;
    if recent.iter().any(|comment| comment.body == body) {
        return Err(Error::conflict(
            "engage.comment_duplicate",
            "You already sent this comment under this post.",
        ));
    }
    Ok(())
}

/// Vì sao phải chờ duyệt; `None`: hiện ngay.
fn hold(body: &str, name: &str, account: &Account, words: &[String]) -> Option<&'static str> {
    if text::contains_any(body, words) || text::contains_any(name, words) {
        return Some(held::WORDS);
    }
    if text::link_count(body) > text::LINKS_MAX {
        return Some(held::LINKS);
    }
    // Chưa có bình luận nào được duyệt, hay vừa đổi tên: người duyệt xem cả tên lẫn chữ.
    if account.approved_name.as_deref() != Some(name) {
        return Some(held::FIRST_COMMENT);
    }
    None
}

/// Hạn xoá của bình luận bị từ chối / spam.
pub(super) fn refused_until(now: Timestamp) -> Result<Timestamp, Error> {
    law::after(now, Duration::from_days(law::REFUSED_DAYS))
}
