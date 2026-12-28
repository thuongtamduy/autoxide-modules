//! Tài khoản bình luận dưới mắt người duyệt: số lần vi phạm, đề nghị chặn theo ngưỡng luật, chặn và bỏ chặn.
//!
//! Chặn chỉ trong phạm vi bình luận (khoá cả tài khoản là việc của `auth`), có hiệu lực ở nút đặt lệnh và mọi nút dưới.
//! Máy chỉ ĐỀ NGHỊ: quyết định chặn là của người (`docs/DECISIONS.md`, mục `engage`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Handle, InTenant, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::accounts::lock_account;
use super::entity::{Account, Action, Block, Comment, status};
use super::events::{self, CommentBlockSnapshot, CommenterBlocked, CommenterUnblocked};
use super::moderation::REASON_MAX;
use super::service::{Comments, actor_kind};
use super::writing::BY_AUTHOR;
use super::{law, scope, text};
use crate::permissions::{COMMENTS_MANAGE, COMMENTS_READ};

/// Một tài khoản bình luận như người duyệt thấy.
pub(crate) struct Commenter {
    pub user_id: Uuid,
    pub display_name: Option<String>,
    pub phone_verified: bool,
    /// Số bình luận bị gỡ vì vi phạm trong 30 và 90 ngày qua, ở mọi website của khách: luật đếm theo tài khoản.
    pub violations_30_days: i64,
    pub violations_90_days: i64,
    pub suggestion: Option<Suggestion>,
    /// Lệnh chặn đang có hiệu lực, trong phạm vi đọc của người gọi.
    pub blocks: Vec<Block>,
}

/// Đề nghị chặn: tối đa `days` ngày (`None`: vô thời hạn), vì đã vi phạm `times` lần trong `within_days` ngày.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Suggestion {
    pub days: Option<i64>,
    pub times: i64,
    pub within_days: i64,
}

/// Lệnh chặn mới.
pub(crate) struct NewBlock {
    pub org_id: Option<Uuid>,
    /// Số ngày; `None`: vô thời hạn.
    pub days: Option<i64>,
    pub reason: String,
    pub by_authority: bool,
}

impl Comments {
    /// Tài khoản `user`; chưa có bình luận nào trong phạm vi đọc của người gọi thì như không có (404).
    pub(crate) async fn commenter(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user: Uuid,
    ) -> Result<Commenter, Error> {
        const NO_OWNER: Option<Col<Block, Uuid>> = None;
        let read = tenant.db().read_latest();
        ensure_seen(&read, principal, user).await?;
        let account = read.find::<Account>().filter(Account::USER_ID.eq(user)).one().await?;
        let now = Timestamp::now();
        let blocks = read
            .find::<Block>()
            .filter(principal.scope(&COMMENTS_READ, Block::ORG_ID, NO_OWNER)?)
            .filter(Block::USER_ID.eq(user))
            .filter(Block::LIFTED_AT.is_null())
            .order_asc(Block::ID)
            .all()
            .await?
            .into_iter()
            .filter(|block| block.active(now))
            .collect();
        let fields = ["display_name", "violations"];
        self.note_read(tenant, principal, "engage.commenter", &[user], &fields).await?;
        Ok(Commenter {
            user_id: user,
            display_name: account.and_then(|account| account.display_name),
            phone_verified: self.phone_verified(tenant, user).await?,
            violations_30_days: violations(&read, user, now, 30).await?,
            violations_90_days: violations(&read, user, now, 90).await?,
            suggestion: suggest(&read, user, now).await?,
            blocks,
        })
    }

    /// Các lệnh chặn trong phạm vi đọc, mới nhất trước.
    pub(crate) async fn blocks(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user: Option<Uuid>,
        active: Option<bool>,
        page: &PageRequest,
    ) -> Result<Page<Block>, Error> {
        const NO_OWNER: Option<Col<Block, Uuid>> = None;
        let read = tenant.db().read();
        let mut find = read.find::<Block>().filter(principal.scope(
            &COMMENTS_READ,
            Block::ORG_ID,
            NO_OWNER,
        )?);
        if let Some(user) = user {
            find = find.filter(Block::USER_ID.eq(user));
        }
        let now = Timestamp::now();
        match active {
            Some(true) => {
                find = find.filter(Block::LIFTED_AT.is_null()).filter(
                    Cond::any().with(Block::UNTIL.is_null()).with(Block::UNTIL.gt(Some(now))),
                );
            }
            Some(false) => {
                find = find.filter(
                    Cond::any()
                        .with(Block::LIFTED_AT.is_not_null())
                        .with(Block::UNTIL.lte(Some(now))),
                );
            }
            None => {}
        }
        find.page(Block::ID, page).await
    }

    pub(crate) async fn block(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user: Uuid,
        input: NewBlock,
    ) -> Result<Block, Error> {
        let mut problems = Vec::new();
        let reason = required_reason(&input.reason, &mut problems);
        if input.days.is_some_and(|days| !(1..=law::BLOCK_DAYS_MAX).contains(&days)) {
            problems.push(
                FieldError::new(
                    "days",
                    "range",
                    "must be between 1 and {max}; leave it out to block until you lift it",
                )
                .with_param("max", law::BLOCK_DAYS_MAX),
            );
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let latest = tenant.db().read_latest();
        ensure_seen(&latest, principal, user).await?;
        let org_id = match input.org_id {
            Some(org) => org,
            None => principal.default_unit(&latest, &COMMENTS_MANAGE).await?.as_uuid(),
        };
        let now = Timestamp::now();
        let until = match input.days {
            Some(days) => Some(law::after(now, Duration::from_days(days))?),
            None => None,
        };
        let transaction = tenant.db().begin_write().await?;
        // Không đòi nút đang mở: khoá người vi phạm có hạn luật đặt (`scope::duty`). Đích là nút người gọi nêu nên ngoài
        // phạm vi thì 403, không phải 404.
        principal.require_at(&transaction, &COMMENTS_MANAGE, scope::target(org_id)).await?;
        // Khoá tài khoản: hai người cùng chặn thì người sau thấy lệnh của người trước; bài đang gửi thì chờ hoặc bị chặn. Khách vừa tách chưa có dòng
        // nào cho người viết đã sang cùng bình luận của họ: tạo ở đây. Từ chối thì transaction huỷ, không dòng nào được dựng lại.
        let known =
            transaction.find::<Account>().filter(Account::USER_ID.eq(user)).exists().await?;
        let account = lock_account(&transaction, tenant, user).await?;
        if account.forgotten_at.is_some() || !known {
            ensure_not_forgotten(&transaction, user, account.forgotten_at.is_some()).await?;
        }
        let standing = transaction
            .find::<Block>()
            .filter(Block::USER_ID.eq(user))
            .filter(Block::ORG_ID.eq(org_id))
            .filter(Block::LIFTED_AT.is_null())
            .all()
            .await?;
        if standing.iter().any(|block| block.active(now)) {
            return Err(Error::conflict(
                "engage.commenter_already_blocked",
                "This account is already blocked there: lift that block first to change it.",
            ));
        }
        let block = Block {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id,
            user_id: user,
            starts_at: now,
            until,
            reason: reason.clone(),
            by_authority: input.by_authority,
            created_by: Some(principal.user_id()),
            lifted_at: None,
            lifted_by: None,
            lift_reason: None,
            ended_at: until,
            created_at: now,
        };
        transaction.insert(block.clone()).exec().await?;
        log_block(&transaction, tenant, principal, &block, "blocked", reason).await?;
        let event = CommenterBlocked(Change::created(CommentBlockSnapshot::from(&block)));
        self.record(&transaction, tenant, Actor::from(principal), events::commenter(user), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(block_id = %block.id, "commenter blocked");
        Ok(block)
    }

    /// Bỏ một lệnh chặn trước hạn. Đã bỏ rồi thì trả nguyên.
    pub(crate) async fn lift(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reason: &str,
    ) -> Result<Block, Error> {
        let mut problems = Vec::new();
        let reason = required_reason(reason, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<Block>()
            .filter(Block::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| block_not_found(id))?;
        scope::write(principal, &transaction, &COMMENTS_MANAGE, before.org_id, || {
            block_not_found(id)
        })
        .await?;
        let now = Timestamp::now();
        if !before.active(now) {
            transaction.rollback().await?;
            return Ok(before);
        }
        let after = Block {
            lifted_at: Some(now),
            lifted_by: Some(principal.user_id()),
            lift_reason: Some(reason.clone()),
            ended_at: Some(now),
            ..before.clone()
        };
        transaction
            .update::<Block>()
            .set(Block::LIFTED_AT, after.lifted_at)
            .set(Block::LIFTED_BY, after.lifted_by)
            .set(Block::LIFT_REASON, after.lift_reason.clone())
            .set(Block::ENDED_AT, after.ended_at)
            .filter(Block::ID.eq(id))
            .exec()
            .await?;
        log_block(&transaction, tenant, principal, &after, "unblocked", reason).await?;
        let event = CommenterUnblocked(Change::updated(
            CommentBlockSnapshot::from(&before),
            CommentBlockSnapshot::from(&after),
        ));
        self.record(
            &transaction,
            tenant,
            Actor::from(principal),
            events::commenter(before.user_id),
            &event,
        )
        .await?;
        transaction.commit().await?;
        Ok(after)
    }
}

/// Người gọi có đọc được ít nhất một bình luận của `user` không: không dò được tài khoản của website khác.
async fn ensure_seen<H: Handle<Access = InTenant>>(
    read: &H,
    principal: &Principal,
    user: Uuid,
) -> Result<(), Error> {
    const NO_OWNER: Option<Col<Comment, Uuid>> = None;
    let seen = read
        .find::<Comment>()
        .filter(principal.scope(&COMMENTS_READ, Comment::ORG_ID, NO_OWNER)?)
        .filter(Comment::AUTHOR_ID.eq(Some(user)))
        .exists()
        .await?;
    if seen {
        return Ok(());
    }
    // Tự xoá hết bình luận không làm mình biến mất khỏi mắt người duyệt: nhật ký còn ghi tài khoản.
    const NO_ACTOR: Option<Col<Action, Uuid>> = None;
    let logged = read
        .find::<Action>()
        .filter(principal.scope(&COMMENTS_READ, Action::ORG_ID, NO_ACTOR)?)
        .filter(Action::USER_ID.eq(Some(user)))
        .exists()
        .await?;
    if logged {
        return Ok(());
    }
    Err(commenter_not_found(user))
}

/// Tài khoản đã xoá thì không còn ai để chặn. Sổ tài khoản không đủ để biết: khách vừa tách không có dòng nào của người còn sống, khách vừa gộp có thể
/// giữ dấu "đã xoá" (`marked`) của tài khoản cùng ID ở khách kia, và dấu tự hết sau 30 ngày. Phải có một dòng nói người đó còn đấy: bình luận không
/// mang dấu, hay lệnh chặn từng đặt (được chép sang cùng nhánh) mà không gì khác nói tài khoản đã bị xoá.
async fn ensure_not_forgotten(
    transaction: &TenantTx,
    user: Uuid,
    marked: bool,
) -> Result<(), Error> {
    let theirs = || transaction.find::<Comment>().filter(Comment::AUTHOR_ID.eq(Some(user)));
    if theirs().filter(Comment::AUTHOR_FORGOTTEN_AT.is_null()).exists().await? {
        return Ok(());
    }
    if !marked && !theirs().exists().await? {
        let erased = transaction
            .find::<Action>()
            .filter(Action::USER_ID.eq(Some(user)))
            .filter(Action::ACTION.eq(BY_AUTHOR.to_owned()))
            .filter(Action::ACTOR_KIND.eq("system".to_owned()))
            .exists()
            .await?;
        // Xoá tài khoản đặt ngày kết thúc cho lệnh vô thời hạn chưa ai gỡ (`privacy.rs`); lệnh khác thì không nói gì về việc đó.
        let blocked = transaction
            .find::<Block>()
            .filter(Block::USER_ID.eq(user))
            .filter(
                Cond::any()
                    .with(Block::ENDED_AT.is_null())
                    .with(Block::LIFTED_AT.is_not_null())
                    .with(Block::UNTIL.is_not_null()),
            )
            .exists()
            .await?;
        if blocked && !erased {
            return Ok(());
        }
    }
    Err(commenter_not_found(user))
}

fn commenter_not_found(user: Uuid) -> Error {
    Error::not_found(
        "engage.commenter_not_found",
        "There is no comment by the account `{id}` in your units, or the account was deleted.",
    )
    .with_param("id", user)
}

/// Số bình luận của `user` bị gỡ vì vi phạm trong `days` ngày qua. Đếm từ chính các bình luận đã gỡ: khôi phục một cái là
/// bớt một lần, không có bộ đếm riêng để lệch.
async fn violations<H: Handle<Access = InTenant>>(
    read: &H,
    user: Uuid,
    now: Timestamp,
    days: i64,
) -> Result<i64, Error> {
    let since = law::before(now, Duration::from_days(days))?;
    read.find::<Comment>()
        .filter(Comment::AUTHOR_ID.eq(Some(user)))
        .filter(Comment::STATUS.eq(status::REMOVED.to_owned()))
        .filter(Comment::REMOVED_AT.gt(Some(since)))
        .count()
        .await
}

async fn suggest<H: Handle<Access = InTenant>>(
    read: &H,
    user: Uuid,
    now: Timestamp,
) -> Result<Option<Suggestion>, Error> {
    // Đã khoá tạm đủ số lần theo yêu cầu cơ quan mà sau đó còn VIẾT thứ vi phạm: vô thời hạn. Lệnh đã bỏ (khiếu nại đúng, nhập
    // nhầm) không tính.
    let ordered = read
        .find::<Block>()
        .filter(Block::USER_ID.eq(user))
        .filter(Block::BY_AUTHORITY.eq(true))
        .filter(Block::UNTIL.is_not_null())
        .filter(Block::LIFTED_AT.is_null())
        .order_asc(Block::ID)
        .all()
        .await?;
    let enough = i64::try_from(ordered.len()).is_ok_and(|count| count >= law::AUTHORITY_BLOCKS);
    if let Some(last) = ordered.last().filter(|_| enough) {
        let again = read
            .find::<Comment>()
            .filter(Comment::AUTHOR_ID.eq(Some(user)))
            .filter(Comment::STATUS.eq(status::REMOVED.to_owned()))
            .filter(Comment::CREATED_AT.gt(last.starts_at))
            .count()
            .await?;
        if again > 0 {
            let within_days = now.since(last.starts_at).as_days().saturating_add(1);
            return Ok(Some(Suggestion { days: None, times: again, within_days }));
        }
    }
    for threshold in law::THRESHOLDS {
        let times = violations(read, user, now, threshold.days).await?;
        if times >= threshold.times {
            return Ok(Some(Suggestion {
                days: Some(threshold.block_days),
                times,
                within_days: threshold.days,
            }));
        }
    }
    Ok(None)
}

fn required_reason(raw: &str, problems: &mut Vec<FieldError>) -> String {
    let before = problems.len();
    let reason = text::clean_note("reason", Some(raw), REASON_MAX, problems);
    if reason.is_none() && problems.len() == before {
        problems.push(FieldError::new("reason", "required", "must not be empty"));
    }
    reason.unwrap_or_default()
}

async fn log_block(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    block: &Block,
    action: &str,
    reason: String,
) -> Result<(), Error> {
    transaction
        .insert(Action {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: block.org_id,
            entry_id: None,
            comment_id: None,
            user_id: Some(block.user_id),
            actor_id: Some(principal.user_id()),
            actor_kind: actor_kind(Some(principal)),
            action: action.to_owned(),
            from_status: None,
            to_status: None,
            reason: Some(reason),
            basis: None,
            created_at: Timestamp::now(),
        })
        .exec()
        .await?;
    Ok(())
}

fn block_not_found(id: Uuid) -> Error {
    Error::not_found("engage.comment_block_not_found", "There is no block `{id}`.")
        .with_param("id", id)
}
