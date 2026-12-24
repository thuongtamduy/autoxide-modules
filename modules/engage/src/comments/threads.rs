//! Luồng bình luận theo bài: bài lấy qua `content::api` (chỉ giữ ID), đóng / mở, theo bài khi bài chuyển nút hay bị xoá.
//!
//! Bài gỡ xuống hay lưu trữ không cần xử lý ở đây: endpoint công khai hỏi `content` ở mỗi request và chỉ trả bình luận của
//! bài ĐANG đăng, nên bài thôi đăng là bình luận ẩn ngay, đăng lại là hiện lại. Chỉ hai việc đổi dữ liệu của module:
//! chuyển nút và xoá hẳn. Cả hai không tin nội dung event (event tới trễ, tới hai lần, sai thứ tự) mà hỏi lại `content`
//! rồi chỉnh cho khớp ([`Comments::sync`]).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::version;
use content::api::{PublishedEntry, SiteAddresses, SiteChoice, SiteScope};
use uuid::Uuid;

use super::entity::{Action, Comment, Report, Thread, status};
use super::events::{self, CommentThreadChanged, CommentThreadSnapshot};
use super::service::{Comments, actor_kind, entry_not_found, lock_thread};
use super::{law, scope};
use crate::permissions::{COMMENTS_MANAGE, COMMENTS_READ};
use crate::row_version::next_version;

/// Event của `content` làm đổi dữ liệu của module.
pub(crate) const WATCHED: [&str; 2] = ["content.entry_deleted", "content.entry_transferred"];

/// Số lần chỉnh lại tối đa khi bài đổi nút liên tục trong lúc chỉnh.
const SYNC_ROUNDS: usize = 5;

/// Website của một request công khai.
pub(super) struct Website {
    /// Các nút nó thấy; `None`: cả khách.
    units: Option<Vec<Uuid>>,
    addresses: SiteAddresses,
}

impl Website {
    /// Bài này có trên website không: đúng nút, đúng ngôn ngữ website phục vụ.
    pub(super) fn shows(&self, entry: &PublishedEntry) -> bool {
        self.units.as_ref().is_none_or(|units| units.contains(&entry.org_id))
            && self.addresses.serves(&entry.locale)
    }
}

impl Comments {
    /// Website mà `site` nêu.
    pub(super) async fn website(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
    ) -> Result<Website, Error> {
        match self.content.site(tenant, site).await? {
            SiteScope::Tenant(addresses) => Ok(Website { units: None, addresses }),
            SiteScope::Units(site) => {
                Ok(Website { units: Some(site.units), addresses: site.addresses })
            }
            // Không nhắc lại khoá người gọi gửi: câu lỗi công khai không phản chiếu chữ lạ.
            SiteScope::Unknown => {
                Err(Error::not_found("engage.site_not_found", "There is no website with this key."))
            }
        }
    }

    /// Bài `id` đang đăng và website `site` thấy được; không thì 404.
    pub(super) async fn live_entry(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        site: SiteChoice<'_>,
    ) -> Result<PublishedEntry, Error> {
        let website = self.website(tenant, site).await?;
        self.content
            .published_entries(tenant, &[id])
            .await?
            .into_iter()
            .find(|entry| website.shows(entry))
            .ok_or_else(|| entry_not_found(id))
    }

    /// Bảo đảm bài có dòng luồng đúng nút hiện tại của nó. Gọi TRƯỚC transaction ghi (hỏi module khác không được nằm trong
    /// transaction của mình).
    pub(super) async fn ensure_thread(
        &self,
        tenant: &TenantContext,
        entry_id: Uuid,
    ) -> Result<(), Error> {
        let unit = self
            .content
            .entry_unit(tenant, entry_id)
            .await?
            .ok_or_else(|| entry_not_found(entry_id))?;
        let thread = tenant
            .db()
            .read_latest()
            .find::<Thread>()
            .filter(Thread::ENTRY_ID.eq(entry_id))
            .one()
            .await?;
        if thread.is_some_and(|thread| thread.org_id == unit) {
            return Ok(());
        }
        self.sync(tenant, entry_id, true).await
    }

    /// Chỉnh luồng của bài cho khớp `content`: đổi nút theo bài, đánh dấu bài đã xoá. `create`: chưa có luồng thì tạo.
    /// Ghi xong hỏi lại: bài vừa đổi nút giữa lúc hỏi và lúc ghi thì chỉnh tiếp, nên bản ghi sau cùng luôn khớp.
    pub(super) async fn sync(
        &self,
        tenant: &TenantContext,
        entry_id: Uuid,
        create: bool,
    ) -> Result<(), Error> {
        let mut unit = self.content.entry_unit(tenant, entry_id).await?;
        for _ in 0..SYNC_ROUNDS {
            place(tenant, entry_id, unit, create).await?;
            let now = self.content.entry_unit(tenant, entry_id).await?;
            if now == unit {
                return Ok(());
            }
            unit = now;
        }
        Err(Error::internal("the post kept moving while its comments followed it"))
    }

    /// Chỉnh luồng của bài `entry_id` theo trạng thái hiện tại của bài; không đổi gì thì không ghi.
    pub(crate) async fn follow(&self, tenant: &TenantContext, entry_id: Uuid) -> Result<(), Error> {
        let unit = self.content.entry_unit(tenant, entry_id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<Thread>().filter(Thread::ENTRY_ID.eq(entry_id));
        let thread = find.one().await?;
        if thread.is_none_or(|thread| Some(thread.org_id) == unit) {
            return Ok(());
        }
        self.sync(tenant, entry_id, false).await
    }

    /// Luồng của các bài trong phạm vi đọc.
    pub(crate) async fn threads(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Thread>, Error> {
        const NO_OWNER: Option<Col<Thread, Uuid>> = None;
        tenant
            .db()
            .read()
            .find::<Thread>()
            .filter(principal.scope(&COMMENTS_READ, Thread::ORG_ID, NO_OWNER)?)
            .page(Thread::ID, page)
            .await
    }

    /// Đóng / mở bình luận của bài `entry_id` (chưa có bình luận nào cũng đóng được). `expected`: phiên bản của luồng nếu
    /// người gọi đã đọc nó.
    pub(crate) async fn set_closed(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        closed: bool,
        expected: Option<Timestamp>,
    ) -> Result<Thread, Error> {
        let hidden = || entry_not_found(entry_id);
        // Quyền trước khi tạo dòng luồng: người ngoài phạm vi không để lại gì.
        let unit = self.content.entry_unit(tenant, entry_id).await?.ok_or_else(hidden)?;
        let transaction = tenant.db().begin_write().await?;
        scope::write(principal, &transaction, &COMMENTS_MANAGE, unit, hidden).await?;
        transaction.rollback().await?;
        self.ensure_thread(tenant, entry_id).await?;

        let transaction = tenant.db().begin_write().await?;
        let before = lock_thread(&transaction, entry_id).await?.ok_or_else(hidden)?;
        scope::write(principal, &transaction, &COMMENTS_MANAGE, before.org_id, hidden).await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        if before.closed == closed {
            transaction.rollback().await?;
            return Ok(before);
        }
        let now = Timestamp::now();
        let after =
            Thread { closed, updated_at: next_version(before.updated_at), ..before.clone() };
        transaction
            .update::<Thread>()
            .set(Thread::CLOSED, closed)
            .set(Thread::UPDATED_AT, after.updated_at)
            .filter(Thread::ID.eq(before.id))
            .exec()
            .await?;
        transaction
            .insert(Action {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: before.org_id,
                entry_id: Some(entry_id),
                comment_id: None,
                user_id: None,
                actor_id: Some(principal.user_id()),
                actor_kind: actor_kind(Some(principal)),
                action: if closed { "thread_closed" } else { "thread_opened" }.to_owned(),
                from_status: None,
                to_status: None,
                reason: None,
                basis: None,
                created_at: now,
            })
            .exec()
            .await?;
        let event = CommentThreadChanged(Change::updated(
            CommentThreadSnapshot::from(&before),
            CommentThreadSnapshot::from(&after),
        ));
        self.record(&transaction, tenant, Actor::from(principal), events::thread(entry_id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }
}

/// Một lượt chỉnh: `unit` là nút của bài lúc hỏi, `None` là bài không còn.
async fn place(
    tenant: &TenantContext,
    entry_id: Uuid,
    unit: Option<Uuid>,
    create: bool,
) -> Result<(), Error> {
    let now = Timestamp::now();
    let transaction = tenant.db().begin_write().await?;
    if create && let Some(org_id) = unit {
        transaction
            .insert(Thread {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id,
                entry_id,
                closed: false,
                entry_deleted: false,
                comment_count: 0,
                created_at: now,
                updated_at: now,
            })
            // Hai người bình luận đầu tiên cùng lúc: người sau dùng dòng của người trước.
            .on_conflict_do_nothing([Thread::TENANT_ID.key(), Thread::ENTRY_ID.key()])
            .exec()
            .await?;
    }
    let Some(thread) = lock_thread(&transaction, entry_id).await? else {
        return transaction.rollback().await;
    };
    match unit {
        None if !thread.entry_deleted => mark_deleted(&transaction, entry_id, now).await?,
        Some(org) if thread.org_id != org => move_to(&transaction, entry_id, org, now).await?,
        _ => {}
    }
    transaction.commit().await
}

/// Bài đã bị xoá: đóng luồng, hẹn xoá mọi bình luận. Bản luật bắt giữ và việc chưa xử lý ở lại tới khi xong (job dọn).
async fn mark_deleted(transaction: &TenantTx, entry_id: Uuid, now: Timestamp) -> Result<(), Error> {
    transaction
        .update::<Thread>()
        .set(Thread::ENTRY_DELETED, true)
        .set(Thread::CLOSED, true)
        .set(Thread::UPDATED_AT, now)
        .filter(Thread::ENTRY_ID.eq(entry_id))
        .exec()
        .await?;
    let purge_at = law::after(now, Duration::from_days(law::ENTRY_DELETED_DAYS))?;
    // Bản từng bị gỡ rồi khôi phục: luật còn bắt giữ quá 30 ngày thì xoá đúng lúc hết hạn đó.
    transaction
        .update::<Comment>()
        .set_expr(Comment::PURGE_AT, Comment::KEPT_UNTIL.expr())
        .filter(Comment::ENTRY_ID.eq(entry_id))
        .filter(Comment::STATUS.ne(status::REMOVED.to_owned()))
        .filter(Comment::KEPT_UNTIL.gt(Some(purge_at)))
        .exec()
        .await?;
    transaction
        .update::<Comment>()
        .set(Comment::PURGE_AT, Some(purge_at))
        .filter(Comment::ENTRY_ID.eq(entry_id))
        .filter(Comment::STATUS.ne(status::REMOVED.to_owned()))
        .filter(
            autoxide_kernel::db::Cond::any()
                .with(Comment::KEPT_UNTIL.is_null())
                .with(Comment::KEPT_UNTIL.lte(Some(purge_at))),
        )
        .filter(
            autoxide_kernel::db::Cond::any()
                .with(Comment::PURGE_AT.is_null())
                .with(Comment::PURGE_AT.gt(Some(purge_at))),
        )
        .exec()
        .await?;
    Ok(())
}

/// Hạn xoá một bình luận của bài ĐÃ xoá mà người duyệt vừa cho hiện: vẫn 30 ngày, hay hết hạn luật giữ nếu muộn hơn.
pub(super) fn entry_deleted_purge(comment: &Comment, now: Timestamp) -> Result<Timestamp, Error> {
    let purge_at = law::after(now, Duration::from_days(law::ENTRY_DELETED_DAYS))?;
    Ok(comment.kept_until.map_or(purge_at, |kept| Ord::max(kept, purge_at)))
}

/// Bài sang website khác: mọi dòng của luồng đi theo, người duyệt của website mới thấy và xử lý tiếp.
async fn move_to(
    transaction: &TenantTx,
    entry_id: Uuid,
    org: Uuid,
    now: Timestamp,
) -> Result<(), Error> {
    transaction
        .update::<Thread>()
        .set(Thread::ORG_ID, org)
        .set(Thread::UPDATED_AT, now)
        .filter(Thread::ENTRY_ID.eq(entry_id))
        .exec()
        .await?;
    transaction
        .update::<Comment>()
        .set(Comment::ORG_ID, org)
        .filter(Comment::ENTRY_ID.eq(entry_id))
        .exec()
        .await?;
    transaction
        .update::<Report>()
        .set(Report::ORG_ID, org)
        .filter(Report::ENTRY_ID.eq(entry_id))
        .exec()
        .await?;
    transaction
        .update::<Action>()
        .set(Action::ORG_ID, org)
        .filter(Action::ENTRY_ID.eq(Some(entry_id)))
        .exec()
        .await?;
    Ok(())
}

#[autoxide_kernel::async_trait]
impl EventHandler for Comments {
    /// Event của `content` về một bài: chỉ lấy id bài, còn lại hỏi `content`.
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let entry = event
            .subject
            .as_deref()
            .and_then(|subject| subject.strip_prefix("content.entry:"))
            .and_then(|id| id.parse::<Uuid>().ok());
        match entry {
            Some(entry) => self.sync(&event.tenant, entry, false).await,
            None => Ok(()),
        }
    }
}
