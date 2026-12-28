//! Báo người có quyền rằng có thứ mới cần xem, qua module `notifications` của core ("nếu có").
//!
//! - **Gộp:** mục đầu tiên mở ra thì hẹn một job sau [`DELAY`]; mọi mục mở trong lúc chờ, và trong [`EVERY`] sau lần báo trước, chung một tin.
//! - **Ai nhận:** người giữ `moderation.read` với tới nút có mục mới, kể cả từ nút trên; mỗi người một tin dù bao nhiêu cửa hàng có mục
//!   (`Recipient::HoldersAcross` của core).
//! - **Không sót, không lặp:** `moderation_state.notice_at` nói đã hẹn hay chưa, chỉ đổi khi giữ khoá dòng đó. Bên mở mục và job cùng lấy khoá này,
//!   nên một mục hoặc được job đang chạy thấy, hoặc tự hẹn được job sau. Job mang giờ hẹn của nó: hẹn lại thì job cũ thành vô hiệu, không gửi trùng.
//! - **Tách, gộp khách:** job không đi theo ai, nên khách nhận tự hẹn lại ([`renew`]) khi còn mục chưa báo. Gộp hai khách thì lấy lần báo CŨ hơn
//!   ([`KeepUntold`]): thà báo thêm một lần còn hơn bỏ sót.
//! - **Không nêu tên hàng, không nêu số lượng:** quyền xem từng thứ chỉ kiểm được khi người đó mở danh sách.

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantLatest, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::{CombineRow, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::{
    Category, Channel, HolderUnits, MAX_UNITS, Notification, NotificationKind,
    NotificationTemplate, Notifier, Recipient, UnitShare,
};
use modules_common::parts::Parts;
use serde::{Deserialize, Serialize};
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

#[derive(Debug, Serialize, Deserialize)]
struct SendNotice {
    /// Giờ hẹn, micro giây như database giữ; `None`: job do bản phát hành trước ghi.
    #[serde(default)]
    at: Option<i64>,
}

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
    // Đã hẹn. Quá hạn cả ngày mà chưa chạy thì job đó đã mất (hỏng hết lượt thử, hay khách vừa chuyển chỗ): hẹn lại.
    if state.notice_at.is_some_and(|at| at + EVERY > Timestamp::now()) {
        return Ok(());
    }
    schedule(jobs, transaction, tenant, &state).await
}

/// Vừa nhận dữ liệu của khách khác, hay vừa được bật lại: job đã hẹn có thể không còn, và mục mới sang chưa ai hẹn. Hẹn lại từ đầu nếu còn mục chưa báo.
pub(crate) async fn renew(
    jobs: &JobQueue,
    transaction: &TenantTx,
    tenant: &TenantContext,
) -> Result<(), Error> {
    let state = rescan::lock_state(transaction, tenant).await?;
    if transaction.find::<Item>().filter(opened_since(state.notified_at)).exists().await? {
        return schedule(jobs, transaction, tenant, &state).await;
    }
    let update = transaction.update::<State>().filter(State::ID.eq(state.id));
    update.set(State::NOTICE_AT, None).exec().await.map(drop)
}

/// Hẹn lần báo tới cho `state` đã khoá, thay lần hẹn cũ nếu có.
async fn schedule(
    jobs: &JobQueue,
    transaction: &TenantTx,
    tenant: &TenantContext,
    state: &State,
) -> Result<(), Error> {
    let soon = Timestamp::now() + DELAY;
    let at = state.notified_at.map_or(soon, |last| soon.max(last + EVERY));
    // Tròn micro giây như database giữ, để job so được.
    let micros = at.as_unix_micros();
    let at = Timestamp::from_unix_micros(micros).unwrap_or(at);
    let update = transaction.update::<State>().filter(State::ID.eq(state.id));
    update.set(State::NOTICE_AT, Some(at)).exec().await?;
    // Hẹn lại đúng giờ cũ thì vẫn một job.
    let options = EnqueueOptions::default().run_at(at).unique_key(format!("{KIND}:{micros}"));
    jobs.enqueue(transaction, tenant, &SendNotice { at: Some(micros) }, options).await?;
    Ok(())
}

/// Gộp hai khách cùng có dòng trạng thái. Lần báo cuối của khách nhận có thể mới hơn lúc mục của khách kia mở ra, và mục đó sẽ không bao giờ được
/// báo: khách kia còn mục chưa báo thì lấy lần báo cũ hơn. Từ khoá, số phiên bản, giờ hẹn vẫn của khách nhận.
pub(crate) struct KeepUntold;

#[autoxide_kernel::async_trait]
impl CombineRow for KeepUntold {
    async fn combine(&self, merged: &TenantLatest<'_>, receiving: &TenantTx) -> Result<(), Error> {
        let Some(from) = merged.find::<State>().one().await? else { return Ok(()) };
        let Some(into) = receiving.find::<State>().one().await? else { return Ok(()) };
        if !merged.find::<Item>().filter(opened_since(from.notified_at)).exists().await? {
            return Ok(());
        }
        // `None`: chưa báo lần nào.
        let last = from.notified_at.zip(into.notified_at).map(|(from, into)| from.min(into));
        let update = receiving.update::<State>().filter(State::ID.eq(into.id));
        update.set(State::NOTIFIED_AT, last).exec().await.map(drop)
    }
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
        let work: SendNotice =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        // Lượt này đã xong ở lần chạy trước, hay có một lần hẹn khác thay nó.
        let mine = |at: Timestamp| work.at.is_none_or(|own| own == at.as_unix_micros());
        if !state.notice_at.is_some_and(|at| at <= now && mine(at)) {
            return Ok(());
        }
        let find = read.find::<Item>().filter(opened_since(state.notified_at));
        let units: Vec<(Uuid,)> = find.select((Item::ORG_ID,)).group_by(Item::ORG_ID).all().await?;
        // Mọi mục đã được sửa hay xem trong lúc chờ: không có gì để báo.
        if units.is_empty() {
            return self.finish(tenant, state.notified_at).await;
        }
        let units = units.into_iter().map(|(id,)| id);
        let units = modules_common::scope::standing(&read, tenant, units).await?;
        let mut parts = Parts::new(&units, MAX_UNITS);
        while let Some(part) = parts.next_part() {
            let people = HolderUnits::new(MODERATION_READ.permission().name());
            let people =
                part.items.iter().fold(people, |all, unit| all.unit(UnitShare::new(*unit)));
            // Khoá theo job: job chạy lại sau khi đứt giữa chừng không gửi hai lần.
            let notification = Notification::new(
                WAITING.key(),
                Recipient::HoldersAcross(people),
                serde_json::json!({}),
                format!("{}:{}", job.id, part.name),
            );
            if let Err(error) = notifier.notify(tenant.id(), notification).await {
                if error.code() == "notifications.group_too_large" && parts.halve(&part) {
                    continue;
                }
                // Server không có module liệt kê được người giữ quyền, hay riêng một nút đã quá đông: chạy lại cũng vậy.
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
