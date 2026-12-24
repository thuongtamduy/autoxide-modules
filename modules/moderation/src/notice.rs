//! Báo người có quyền rằng có thứ mới cần xem, qua module `notifications` của core ("nếu có").
//!
//! - **Gộp:** mục đầu tiên mở ra thì hẹn một job sau [`DELAY`]; mọi mục mở trong lúc chờ, và trong [`EVERY`] sau lần báo trước, chung một tin.
//! - **Ai nhận:** người giữ `moderation.read` ở nút có mục mới, hay ở một nút trên nó. Mỗi nút một nhóm, chỉ tính quyền giao ĐÚNG ở nút đó:
//!   người quản lý cả chuỗi nhận một tin, không nhận một tin cho mỗi cửa hàng.
//! - **Không sót, không lặp:** `moderation_state.notice_at` nói đã hẹn hay chưa, chỉ đổi khi giữ khoá dòng đó. Bên mở mục và job cùng lấy khoá này,
//!   nên một mục hoặc được job đang chạy thấy, hoặc tự hẹn được job sau.
//! - **Không nêu tên hàng, không nêu số lượng:** quyền xem từng thứ chỉ kiểm được khi người đó mở danh sách.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::{
    Category, Channel, HolderGroup, Notification, NotificationKind, NotificationTemplate, Notifier,
    Recipient,
};
use serde::Serialize;
use uuid::Uuid;

use crate::entity::{Item, State, status};
use crate::permissions::MODERATION_READ;
use crate::rescan;

const DELAY: Duration = Duration::from_mins(10);
const EVERY: Duration = Duration::from_hours(24);
/// Mục được ghi giờ trước khi commit: lần sau xét lại cả đoạn này, thà báo thừa một lần còn hơn sót.
const OVERLAP: Duration = Duration::from_mins(1);

pub(crate) const WAITING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "moderation.items_waiting",
        "Something needs a second look",
        "Some products, posts or other texts contain words that may point to goods the law bans or restricts. Nothing was \
         hidden or changed: open the list of what needs a second look, correct it, or mark it as fine.",
        "Some texts need a second look",
    ),
)
.server_only();

#[derive(Debug, Serialize)]
struct SendNotice {}

impl Job for SendNotice {
    const KIND: &'static str = KIND;
}

pub(crate) const KIND: &str = "moderation.send_notice";

/// Có mục vừa mở trong `transaction`: hẹn báo, trừ khi đã hẹn. Giữ khoá dòng trạng thái tới hết transaction.
pub(crate) async fn plan(
    jobs: &JobQueue,
    transaction: &TenantTx,
    tenant: &TenantContext,
) -> Result<(), Error> {
    let state = rescan::lock_state(transaction, tenant).await?;
    let now = Timestamp::now();
    // Đã hẹn. Quá hạn cả ngày mà chưa chạy thì job đó đã mất (hỏng hết lượt thử, hay khách vừa chuyển chỗ): hẹn lại.
    if state.notice_at.is_some_and(|at| at + EVERY > now) {
        return Ok(());
    }
    let soon = now + DELAY;
    let at = state.notified_at.map_or(soon, |last| soon.max(last + EVERY));
    let update = transaction.update::<State>().filter(State::ID.eq(state.id));
    update.set(State::NOTICE_AT, Some(at)).exec().await?;
    let options = EnqueueOptions::default().run_at(at);
    jobs.enqueue(transaction, tenant, &SendNotice {}, options).await?;
    Ok(())
}

/// `notifier` thiếu (server không có module `notifications`): job vẫn chạy và không làm gì.
pub(crate) struct NoticeHandler {
    pub notifier: Option<Arc<dyn Notifier>>,
    pub jobs: JobQueue,
}

#[autoxide_kernel::async_trait]
impl JobHandler for NoticeHandler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.notifier, &job.tenant) else { return Ok(()) };
        let now = Timestamp::now();
        let read = tenant.db().read_latest();
        let Some(state) = read.find::<State>().one().await? else { return Ok(()) };
        // Lượt này đã xong ở lần chạy trước, hay có một lần hẹn mới hơn thay nó.
        if state.notice_at.is_none_or(|at| at > now) {
            return Ok(());
        }
        let find = read.find::<Item>().filter(opened_since(state.notified_at));
        let units: Vec<(Uuid,)> = find.select((Item::ORG_ID,)).group_by(Item::ORG_ID).all().await?;
        // Mọi mục đã được sửa hay xem trong lúc chờ: không có gì để báo.
        if units.is_empty() {
            return self.finish(tenant, state.notified_at).await;
        }
        let units: Vec<OrgId> = units.into_iter().map(|(id,)| OrgId::from_uuid(id)).collect();
        let above = OrgTree::ancestors_of(&read, tenant.id(), &units).await?;
        let mut groups: BTreeSet<Uuid> = units.iter().map(|unit| unit.as_uuid()).collect();
        groups.extend(above.into_iter().map(|(_, ancestor)| ancestor.as_uuid()));
        groups.insert(root_of(tenant.id()).as_uuid());
        for unit in groups {
            let holders =
                HolderGroup::new(MODERATION_READ.permission().name(), unit).not_inherited();
            // Khoá theo job: job chạy lại sau khi đứt giữa chừng không gửi hai lần.
            let notification = Notification::new(
                WAITING.key(),
                Recipient::Holders(holders),
                serde_json::json!({}),
                job.id.to_string(),
            );
            if let Err(error) = notifier.notify(tenant.id(), notification).await {
                // Server không có module liệt kê được người giữ quyền, hay nhóm quá đông: chạy lại cũng vậy.
                if matches!(
                    error.code(),
                    "notifications.group_unavailable" | "notifications.group_too_large"
                ) {
                    tracing::warn!(
                        code = error.code(),
                        "nobody was told that something needs a second look"
                    );
                    continue;
                }
                return Err(error);
            }
        }
        self.finish(tenant, Some(now)).await
    }
}

impl NoticeHandler {
    /// Hết lượt này, lần báo cuối là `last`. Mục mở trong lúc job chạy thấy đã hẹn nên không tự hẹn: hẹn thay cho nó.
    async fn finish(&self, tenant: &TenantContext, last: Option<Timestamp>) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let state = rescan::lock_state(&transaction, tenant).await?;
        let update = transaction.update::<State>().filter(State::ID.eq(state.id));
        update.set(State::NOTIFIED_AT, last).set(State::NOTICE_AT, None).exec().await?;
        if transaction.find::<Item>().filter(opened_since(last)).exists().await? {
            plan(&self.jobs, &transaction, tenant).await?;
        }
        transaction.commit().await
    }
}

/// Mục đang chờ, mở ra từ lần báo `last` (lùi lại [`OVERLAP`]).
fn opened_since(last: Option<Timestamp>) -> Cond<Item> {
    let open = Cond::all().with(Item::STATUS.eq(status::OPEN.to_owned()));
    match last {
        Some(last) => open.with(Item::OPENED_AT.gt(last - OVERLAP)),
        None => open,
    }
}
