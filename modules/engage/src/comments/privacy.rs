//! Dữ liệu cá nhân của phần bình luận: xuất theo tài khoản, xoá khi tài khoản bị xoá (đăng ký chung ở `people.rs`), dọn theo
//! hạn lưu. Mọi thứ ở đây chỉ cần database nên chạy cả khi module bị tắt (`Module::dormant`).

use std::collections::BTreeSet;

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::privacy::{DataCategory, Keep, PeoplePage, RetentionPolicy, Subject};
use autoxide_kernel::tenancy::{CrossTenant, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use super::accounts::lock_account;
use super::entity::{Account, Action, Block, Comment, Report, status};
use super::law;
use super::service::{lock_thread, save};
use super::writing::withdraw_comment;
use crate::people::PersonPart;

pub(crate) const CLEANUP: &str = "engage.cleanup_comments";

pub(crate) const SWEEP: CrossTenant = CrossTenant::new(
    "engage.cleanup_comments",
    "Delete the comments, reports, blocks and moderation log of every tenant whose retention period has ended.",
);

/// Dấu của tài khoản đã xoá: request đang chạy dở bằng phiên cũ của họ không ghi lại tên hay bình luận nào.
const FORGOTTEN_DAYS: i64 = 30;

/// Số dòng mỗi lượt của job dọn: transaction ngắn, không giữ khoá ghi lâu.
const BATCH: u64 = 200;

pub(crate) fn retention() -> [RetentionPolicy; 3] {
    [
        RetentionPolicy::new(
            "engage.comments",
            "Comments with the account and display name of their author: kept until the author, a moderator or the \
             deletion of the account deletes them. Refused comments and spam: 90 days. Comments of a deleted post: 30 \
             days. Comments taken down for breaking the law: 24 months, even when the account is deleted (Decree \
             333/2026/ND-CP, Article 16; Decree 147/2024/ND-CP, Article 27).",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
        RetentionPolicy::new(
            "engage.comment_log",
            "Moderation log, answered reports and ended blocks (account ids, decisions, reasons and legal grounds, never \
             the text of a comment): 24 months (same decrees).",
            DataCategory::Basic,
            Keep::Days(731),
        ),
        RetentionPolicy::new(
            "engage.comment_accounts",
            "The display name an account chose for its comments: kept until the account is deleted.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
    ]
}

/// Dữ liệu phần bình luận giữ về một tài khoản.
pub(crate) struct CommentPerson;

#[autoxide_kernel::async_trait]
impl PersonPart for CommentPerson {
    fn name(&self) -> &'static str {
        "comments"
    }

    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read();
        let account = read.find::<Account>().filter(Account::USER_ID.eq(user_id)).one().await?;
        let comments = read
            .find::<Comment>()
            .filter(Comment::AUTHOR_ID.eq(Some(user_id)))
            .order_asc(Comment::ID)
            .all()
            .await?;
        let reports = read
            .find::<Report>()
            .filter(Report::REPORTER_ID.eq(Some(user_id)))
            .order_asc(Report::ID)
            .all()
            .await?;
        let blocks = read
            .find::<Block>()
            .filter(Block::USER_ID.eq(user_id))
            .order_asc(Block::ID)
            .all()
            .await?;
        Ok(json!({
            "account": account.map(|account| json!({
                "display_name": account.display_name,
                "created_at": account.created_at,
            })),
            "comments": comments.iter().map(|comment| json!({
                "id": comment.id,
                "entry_id": comment.entry_id,
                "display_name": comment.author_name,
                "body": comment.body,
                "status": comment.status,
                "basis": comment.basis,
                "kept_until": comment.kept_until,
                "created_at": comment.created_at,
                "edited_at": comment.edited_at,
            })).collect::<Vec<_>>(),
            "reports": reports.iter().map(|report| json!({
                "comment_id": report.comment_id,
                "source": report.source,
                "reason": report.reason,
                "note": report.note,
                "created_at": report.created_at,
            })).collect::<Vec<_>>(),
            "blocks": blocks.iter().map(|block| json!({
                "starts_at": block.starts_at,
                "until": block.until,
                "reason": block.reason,
                "lifted_at": block.lifted_at,
            })).collect::<Vec<_>>(),
        }))
    }

    /// Bỏ tên hiển thị và mọi bình luận của họ. Bản đã gỡ vì vi phạm ở lại tới hết hạn luật bắt giữ; bản đang
    /// có người báo thì ẩn ngay, chữ ở lại tới khi người duyệt quyết. Nhật ký duyệt, lệnh chặn giữ ID tài khoản (không tên)
    /// tới hết hạn của chúng.
    async fn forget(&self, tenant: &TenantContext, user: Uuid) -> Result<(), Error> {
        // Dòng tài khoản trước: bài đang gửi giữ khoá dòng này nên xong trước, bài sau không thấy tài khoản thì bị từ chối.
        // Nhờ vậy vòng dưới đây thấy đủ mọi bình luận.
        let transaction = tenant.db().begin_write().await?;
        let now = Timestamp::now();
        let account = lock_account(&transaction, tenant, user).await?;
        // Chỉ còn ID và giờ xoá, vài ngày: request còn dở của phiên cũ thấy dấu này thì bị từ chối.
        transaction
            .update::<Account>()
            .set(Account::DISPLAY_NAME, None)
            .set(Account::APPROVED_NAME, None)
            .set(Account::FORGOTTEN_AT, Some(account.forgotten_at.unwrap_or(now)))
            .set(Account::UPDATED_AT, now)
            .filter(Account::USER_ID.eq(user))
            .exec()
            .await?;
        transaction.commit().await?;
        // Người báo: việc vẫn phải xử lý, chỉ bỏ dấu người báo. Transaction riêng: người duyệt khoá báo vi phạm rồi mới tới tài khoản, giữ cả hai ở đây theo
        // thứ tự ngược lại thì kẹt nhau khi người này báo chính bình luận của mình.
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Report>()
            .set(Report::REPORTER_ID, None)
            .filter(Report::REPORTER_ID.eq(Some(user)))
            .exec()
            .await?;
        transaction.commit().await?;
        let mut withdrawn = 0_u64;
        // Mọi bình luận chưa mang dấu, kể cả bản đã gỡ: người duyệt khôi phục nó sau này thì dấu nói là không đăng lại. Khôi phục cùng lúc thì hoặc xong
        // trước, vòng này thấy bản vừa hiện; hoặc xong sau, và thấy dấu.
        while let Some(comment) = tenant
            .db()
            .read_latest()
            .find::<Comment>()
            .filter(Comment::AUTHOR_ID.eq(Some(user)))
            .filter(Comment::AUTHOR_FORGOTTEN_AT.is_null())
            .order_asc(Comment::ID)
            .limit(1)
            .one()
            .await?
        {
            // Mỗi bình luận một transaction ngắn, khoá luồng của nó như mọi lệnh ghi khác.
            let transaction = tenant.db().begin_write().await?;
            lock_thread(&transaction, comment.entry_id).await?;
            let current = transaction
                .find::<Comment>()
                .filter(Comment::ID.eq(comment.id))
                .for_update()
                .one()
                .await?;
            if let Some(current) = current
                && current.author_id == Some(user)
                && current.author_forgotten_at.is_none()
            {
                forget_author(&transaction, tenant, &current, now).await?;
                withdrawn += u64::from(!current.is(status::REMOVED));
            }
            transaction.commit().await?;
        }
        let transaction = tenant.db().begin_write().await?;
        lock_account(&transaction, tenant, user).await?;
        // Lệnh chặn vô thời hạn không còn chặn ai: tính hạn giữ từ bây giờ, nếu không nó giữ ID mãi. Sau cùng, khi mọi bình luận đã
        // có dấu: từ đây không ai đặt được lệnh mới (`commenters.rs`), lệnh đặt trong lúc vòng trên chạy cũng được tính.
        transaction
            .update::<Block>()
            .set(Block::ENDED_AT, Some(now))
            .filter(Block::USER_ID.eq(user))
            .filter(Block::ENDED_AT.is_null())
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user, comments = withdrawn, "comments of a deleted account removed");
        Ok(())
    }

    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let comments = read.find::<Comment>().filter(Comment::AUTHOR_FORGOTTEN_AT.is_null());
        let accounts = read.find::<Account>().filter(Account::FORGOTTEN_AT.is_null());
        let blocks = read.find::<Block>().filter(Block::ENDED_AT.is_null());
        Ok(page.merge([
            page.read(comments, Comment::AUTHOR_ID).await?,
            page.read(accounts, Account::USER_ID).await?,
            page.read(blocks, Block::USER_ID).await?,
            page.read(read.find::<Report>(), Report::REPORTER_ID).await?,
        ]))
    }

    /// Chỉ tài khoản đăng nhập viết được bình luận, và báo vi phạm của người không có tài khoản không giữ email hay số điện thoại nào.
    async fn export_subject(&self, _: &TenantContext, _: &Subject) -> Result<Value, Error> {
        Ok(Value::Null)
    }

    async fn forget_subject(&self, _: &TenantContext, _: &Subject) -> Result<(), Error> {
        Ok(())
    }
}

/// Đánh dấu người viết của `before` (đã khoá) đã xoá tài khoản lúc `now`; bản còn hiện, đang chờ hay bị từ chối thì xoá theo.
async fn forget_author(
    transaction: &TenantTx,
    tenant: &TenantContext,
    before: &Comment,
    now: Timestamp,
) -> Result<(), Error> {
    if !before.is(status::REMOVED) && !before.is(status::DELETED) {
        return withdraw_comment(transaction, tenant, None, before, Some(now)).await;
    }
    // Luật bắt giữ, hay còn việc đang xử lý: chữ ở lại.
    let after = Comment { author_forgotten_at: Some(now), updated_at: now, ..before.clone() };
    save(transaction, before, after).await.map(drop)
}

/// Dọn theo hạn lưu, mọi khách trong một database. Chạy lại vô hại.
pub(crate) struct Cleanup;

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let now = Timestamp::now();
        let comments = purge_comments(job, now).await?;
        let log_end = law::kept_since(now)?;
        let transaction = job.sweep_all_tenants(&SWEEP)?.begin_write().await?;
        let actions =
            transaction.delete::<Action>().filter(Action::CREATED_AT.lt(log_end)).exec().await?;
        let reports = transaction
            .delete::<Report>()
            .filter(Report::RESOLVED_AT.lt(Some(log_end)))
            .exec()
            .await?;
        let forgotten = law::before(now, Duration::from_days(FORGOTTEN_DAYS))?;
        let accounts = transaction
            .delete::<Account>()
            .filter(Account::FORGOTTEN_AT.lt(Some(forgotten)))
            .exec()
            .await?;
        transaction.commit().await?;
        let blocks = purge_blocks(job, log_end).await?;
        tracing::info!(
            comments,
            actions,
            reports,
            blocks,
            accounts,
            "expired comment data removed"
        );
        Ok(())
    }
}

/// Lệnh chặn đã hết hiệu lực từ trước `log_end`. Lệnh vô thời hạn chưa ai gỡ của người còn tài khoản thì vẫn đang chặn: ngày kết thúc đó là của
/// tài khoản cùng ID đã xoá ở một khách nay đã gộp vào, nên bỏ nó đi.
async fn purge_blocks(job: &JobContext, log_end: Timestamp) -> Result<u64, Error> {
    let sweep = job.sweep_all_tenants(&SWEEP)?;
    let mut purged = 0_u64;
    loop {
        let transaction = sweep.begin_write().await?;
        let due = transaction
            .find::<Block>()
            .filter(Block::ENDED_AT.lt(Some(log_end)))
            .order_asc(Block::ID)
            .limit(BATCH)
            .all()
            .await?;
        if due.is_empty() {
            transaction.rollback().await?;
            return Ok(purged);
        }
        let open = |block: &&Block| block.until.is_none() && block.lifted_at.is_none();
        let users = due.iter().filter(open).map(|block| block.user_id);
        let living: BTreeSet<(Uuid, Uuid)> = transaction
            .find::<Account>()
            .filter(Account::USER_ID.is_in(users))
            .filter(Account::FORGOTTEN_AT.is_null())
            .all()
            .await?
            .into_iter()
            .map(|account| (account.tenant_id.as_uuid(), account.user_id))
            .collect();
        let (kept, gone): (Vec<&Block>, Vec<&Block>) = due.iter().partition(|block| {
            open(block) && living.contains(&(block.tenant_id.as_uuid(), block.user_id))
        });
        transaction
            .update::<Block>()
            .set(Block::ENDED_AT, None)
            .filter(Block::ID.is_in(kept.iter().map(|block| block.id)))
            .exec()
            .await?;
        let gone = gone.iter().map(|block| block.id);
        purged += transaction.delete::<Block>().filter(Block::ID.is_in(gone)).exec().await?;
        transaction.commit().await?;
    }
}

/// Bình luận tới hạn xoá. Còn việc chưa xử lý thì để lại; còn trả lời bám vào thì chỉ bỏ chữ và người viết.
async fn purge_comments(job: &JobContext, now: Timestamp) -> Result<u64, Error> {
    let sweep = job.sweep_all_tenants(&SWEEP)?;
    // Mới trước, cũ sau: trả lời luôn mới hơn gốc nên cả luồng cùng tới hạn thì đi hết trong một lần chạy.
    let mut before = Uuid::max();
    let mut purged = 0_u64;
    loop {
        let transaction = sweep.begin_write().await?;
        let due = transaction
            .find::<Comment>()
            .filter(Comment::PURGE_AT.lt(Some(now)))
            .filter(Comment::OPEN_REPORTS.eq(0))
            .filter(Comment::ID.lt(before))
            .order_desc(Comment::ID)
            .limit(BATCH)
            .all()
            .await?;
        let Some(last) = due.last() else {
            transaction.rollback().await?;
            return Ok(purged);
        };
        before = last.id;
        for comment in due {
            // Điều kiện hạn nằm lại trong câu ghi: người duyệt vừa khôi phục (bỏ hạn), hay cơ quan vừa
            // yêu cầu gỡ (có việc mới) thì không xoá nữa.
            let has_replies = transaction
                .find::<Comment>()
                .filter(Comment::ROOT_ID.eq(Some(comment.id)))
                .exists()
                .await?;
            if has_replies {
                let mut empty = comment.clone();
                empty.wipe(law::after(now, Duration::from_days(law::ENTRY_DELETED_DAYS))?);
                purged += transaction
                    .update::<Comment>()
                    .set(Comment::STATUS, empty.status)
                    .set(Comment::BODY, empty.body)
                    .set(Comment::AUTHOR_NAME, empty.author_name)
                    .set(Comment::AUTHOR_ID, None)
                    .set(Comment::HELD_FOR, None)
                    .set(Comment::BASIS, None)
                    .set(Comment::EDITED_AT, None)
                    .set(Comment::KEPT_UNTIL, None)
                    // Xem lại sau, khi trả lời có thể đã hết.
                    .set(Comment::PURGE_AT, empty.purge_at)
                    .filter(Comment::ID.eq(comment.id))
                    .filter(Comment::PURGE_AT.lt(Some(now)))
                    .filter(Comment::OPEN_REPORTS.eq(0))
                    .exec()
                    .await?;
            } else {
                purged += transaction
                    .delete::<Comment>()
                    .filter(Comment::ID.eq(comment.id))
                    .filter(Comment::PURGE_AT.lt(Some(now)))
                    .filter(Comment::OPEN_REPORTS.eq(0))
                    .exec()
                    .await?;
            }
        }
        transaction.commit().await?;
    }
}
