//! Báo người có việc phải làm, qua module `notifications` của core ("nếu có"): bài chờ duyệt, lịch đăng / gỡ không chạy được, bài mất
//! chuyên mục vì dời nút (`moved_units.rs`).
//!
//! - **Gộp theo khoảng, không cần bảng:** việc đầu tiên trong một khoảng ([`REVIEWS`], [`FAILURES`]) xếp một job chạy lúc hết khoảng, cùng
//!   transaction với việc đó; khoá duy nhất của job là khoảng nên việc sau trong khoảng không xếp thêm. Khoá còn giữ sau khi job xong
//!   (core), nên mỗi khách tối đa một lượt báo mỗi khoảng.
//! - **Không sót ở ranh giới:** khoảng tính từ đúng giờ ghi trong dòng (`review_requested_at`, `finished_at`), cũng là giờ job hỏi lại, nên
//!   một việc luôn thuộc khoảng của job mà nó xếp.
//! - **Ai nhận:** người đăng được bài đó, tức là giữ `content.publish` với tới nút của nó, kể cả từ nút trên; mỗi người một tin dù bao nhiêu nút
//!   có việc (`Recipient::HoldersAcross` của core). Người chỉ có `content.publish_own` mà tự hẹn thì nhận tin riêng về
//!   lịch của mình ([`TellScheduler`]).
//! - **Không nêu tiêu đề, không nêu số lượng:** quyền đọc từng bài chỉ kiểm được khi người đó mở danh sách.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AcceptedBy, Queries, Tenant, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::{
    Category, Channel, HolderUnits, MAX_UNITS, Notification, NotificationKind,
    NotificationTemplate, Notifier, Recipient, UnitShare,
};
use modules_common::parts::Parts;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ai_label::EntryAi;
use crate::permissions::CONTENT_PUBLISH;
use crate::schedules::{FAILED, Schedule};
use crate::scope;

/// Bài chờ duyệt: tối đa một tin mỗi giờ.
const REVIEWS: Duration = Duration::from_hours(1);
/// Lịch hỏng: báo sớm hơn, vì bài đáng ra đang trên website. Đủ để gộp các bài hẹn cùng giờ.
pub(crate) const FAILURES: Duration = Duration::from_mins(10);
/// Chờ thêm sau khi hết khoảng: việc ghi giờ trước khi commit.
const GRACE: Duration = Duration::from_mins(1);

/// Khách vừa tách ra nhìn lại chừng này trước lúc tách ([`after_split`]): đủ một khoảng dài nhất đang chờ cộng thời gian chép dữ liệu.
const BEFORE_SPLIT: Duration = Duration::from_hours(3);

const CHANNELS: &[Channel] = &[Channel::InApp, Channel::Email];
/// Trang quản trị mở từ thông báo. Giao diện phải có hai trang này; chúng đọc `GET /reviews` và `GET /schedules?status=failed`.
const REVIEWS_PAGE: &str = "/content/reviews";
const FAILURES_PAGE: &str = "/content/schedules?status=failed";

pub(crate) const REVIEWS_WAITING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "content.reviews_waiting",
        "Posts or pages are waiting for a review",
        "Someone sent posts or pages for review. They stay off the website until a person who may publish checks and \
         publishes them, or declines the request. Open the list of what is waiting.",
        "Posts or pages are waiting for a review",
    ),
)
.server_only();

pub(crate) const SCHEDULES_FAILED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "content.schedules_failed",
        "A scheduled post or page was not published or taken down",
        "A schedule could not run at its time, or will not run because the account that made it was deleted. A post or page \
         is not published, or stays on the website. Open the list of failed schedules to see which one and why, then \
         publish, take down or schedule it again.",
        "A scheduled post or page was not published or taken down",
    ),
)
.server_only();

pub(crate) const LINKS_LOST: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "content.links_lost",
        "Posts no longer show some of their categories or authors",
        "A unit was moved in the organization tree. Posts or pages there use categories, tags or authors of a unit that is \
         no longer above theirs, so the website of their unit does not show them. Open the list, then choose other \
         categories and authors. If the unit is moved back, they show again.",
        "Posts no longer show some of their categories or authors",
    ),
)
.server_only();

/// Khoảng gộp `[from, to)` chứa một thời điểm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Span {
    from: Timestamp,
    to: Timestamp,
}

impl Span {
    pub(crate) fn around(at: Timestamp, length: Duration) -> Span {
        let seconds = at.as_unix_seconds();
        let every = length.as_secs().max(1);
        let from = Timestamp::from_unix_seconds(seconds - seconds.rem_euclid(every)).unwrap_or(at);
        Span { from, to: from + length }
    }

    pub(crate) fn options(self, what: &str) -> EnqueueOptions {
        let key = format!("{what}:{}", self.from.as_unix_seconds());
        EnqueueOptions::default().run_at(self.to + GRACE).unique_key(key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum What {
    Reviews,
    Failures,
}

/// Báo người đăng bài về mọi việc loại `what` trong một khoảng.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellPublishers {
    what: What,
    span: Span,
}

impl Job for TellPublishers {
    const KIND: &'static str = "content.tell_publishers";
}

/// Báo riêng người tự hẹn lịch mà không giữ `content.publish`.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellScheduler {
    user_id: Uuid,
}

impl Job for TellScheduler {
    const KIND: &'static str = "content.tell_scheduler";
}

/// Một mục vừa được gửi duyệt lúc `at` trong `transaction`.
pub(crate) async fn review_requested(
    transaction: &TenantTx,
    tenant: &TenantContext,
    at: Timestamp,
) -> Result<(), Error> {
    let span = Span::around(at, REVIEWS);
    let job = TellPublishers { what: What::Reviews, span };
    queue().enqueue(transaction, tenant, &job, span.options("reviews")).await?;
    Ok(())
}

/// Lịch `schedule` vừa thành `failed` trong `transaction`; `asked`: người hẹn, với quyền lúc hẹn.
pub(crate) async fn schedule_failed(
    transaction: &TenantTx,
    tenant: &TenantContext,
    schedule: &Schedule,
    asked: Option<&Principal>,
) -> Result<(), Error> {
    let span = Span::around(schedule.finished_at.unwrap_or_else(Timestamp::now), FAILURES);
    let job = TellPublishers { what: What::Failures, span };
    queue().enqueue(transaction, tenant, &job, span.options("failures")).await?;
    if let Some(person) = asked
        && !scope::allows(person, transaction, &CONTENT_PUBLISH, schedule.org_id).await?
    {
        let user_id = person.user_id();
        let options = span.options(&format!("failures:{user_id}"));
        queue().enqueue(transaction, tenant, &TellScheduler { user_id }, options).await?;
    }
    Ok(())
}

/// Khách `tenant` tách ra lúc `split_at`. Lượt báo đang chờ ở khách cũ ở lại đó và không thấy bài của nhánh nữa, nên khách mới xếp lại cho việc còn dở:
/// bài gửi duyệt và lịch hỏng từ [`BEFORE_SPLIT`] trước lúc tách tới giờ (module có thể bật lại nhiều ngày sau), và bài mất chuyên mục vì dời nút trước lúc tách. Việc khách cũ đã báo ngay
/// trước lúc tách thì được nhắc lại: thừa một tin còn hơn sót.
pub(crate) async fn after_split(
    transaction: &TenantTx,
    tenant: &TenantContext,
    split_at: Timestamp,
) -> Result<(), Error> {
    let now = Timestamp::now();
    for (what, length, key) in
        [(What::Reviews, REVIEWS, "reviews"), (What::Failures, FAILURES, "failures")]
    {
        let current = Span::around(now, length);
        let span = Span { from: split_at.min(current.from) - BEFORE_SPLIT, to: current.to };
        let units = match what {
            What::Reviews => reviews(transaction, span).await?,
            What::Failures => failures(transaction, span).await?,
        };
        if !units.is_empty() {
            // Khoá của khoảng hiện tại: việc mới trong khoảng này không xếp thêm lượt nữa, lượt này nói luôn cho nó.
            let options = current.options(key);
            queue().enqueue(transaction, tenant, &TellPublishers { what, span }, options).await?;
        }
    }
    let root = root_of(tenant.id()).as_uuid();
    crate::moved_units::queue(transaction, tenant, root).await
}

fn queue() -> JobQueue {
    JobQueue::new("content")
}

/// Khai các loại thông báo và job của chúng. Không có `notifications` thì job vẫn chạy và không làm gì.
pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    let notifier = context.optional::<dyn Notifier>()?;
    if let Some(notifier) = &notifier {
        notifier.declare(REVIEWS_WAITING)?;
        notifier.declare(SCHEDULES_FAILED)?;
        notifier.declare(LINKS_LOST)?;
    }
    // Chạy cả khi gói của khách chỉ đọc: bài vẫn đang chờ, lịch vẫn hỏng.
    let publishers = Arc::new(ToPublishers(notifier.clone()));
    let publishers = JobRegistration::new(TellPublishers::KIND, publishers);
    context.job(publishers.allowed_while_read_only())?;
    crate::moved_units::start(context, notifier.clone())?;
    let scheduler = JobRegistration::new(TellScheduler::KIND, Arc::new(ToScheduler(notifier)));
    context.job(scheduler.allowed_while_read_only())
}

struct ToPublishers(Option<Arc<dyn Notifier>>);

#[autoxide_kernel::async_trait]
impl JobHandler for ToPublishers {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.0, &job.tenant) else { return Ok(()) };
        let TellPublishers { what, span } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let units = match what {
            What::Reviews => reviews(&tenant.db().read_latest(), span).await?,
            What::Failures => failures(&tenant.db().read_latest(), span).await?,
        };
        // Đã duyệt, rút hay xoá hết trong lúc chờ: không có gì để báo.
        if units.is_empty() {
            return Ok(());
        }
        let (kind, page) = match what {
            What::Reviews => (REVIEWS_WAITING, REVIEWS_PAGE),
            What::Failures => (SCHEDULES_FAILED, FAILURES_PAGE),
        };
        tell(notifier.as_ref(), tenant, job.id, &units, kind, page).await
    }
}

/// Báo người giữ `content.publish` với tới một trong các nút `units`: mỗi người một tin dù bao nhiêu nút. `job`: job đang gửi, làm khoá chống
/// gửi hai lần.
pub(crate) async fn tell(
    notifier: &dyn Notifier,
    tenant: &TenantContext,
    job: Uuid,
    units: &[Uuid],
    kind: NotificationKind,
    page: &str,
) -> Result<(), Error> {
    let latest = tenant.db().read_latest();
    let units = modules_common::scope::standing(&latest, tenant, units.iter().copied()).await?;
    let mut parts = Parts::new(&units, MAX_UNITS);
    while let Some(part) = parts.next_part() {
        let people =
            part.items.iter().fold(HolderUnits::new(CONTENT_PUBLISH.name()), |all, unit| {
                all.unit(UnitShare::new(*unit))
            });
        let key = format!("{job}:{}", part.name);
        let people = Recipient::HoldersAcross(people);
        let sent = send(notifier, tenant, key, kind, people, page).await?;
        if sent == Sent::TooMany && !parts.halve(&part) {
            tracing::warn!(
                kind = kind.key(),
                "too many people at one unit: a content notice was not sent"
            );
        }
    }
    Ok(())
}

struct ToScheduler(Option<Arc<dyn Notifier>>);

#[autoxide_kernel::async_trait]
impl JobHandler for ToScheduler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.0, &job.tenant) else { return Ok(()) };
        let TellScheduler { user_id } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let person = Recipient::User(user_id);
        let key = job.id.to_string();
        send(notifier.as_ref(), tenant, key, SCHEDULES_FAILED, person, FAILURES_PAGE)
            .await
            .map(drop)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Sent {
    Done,
    /// Quá đông người nhận cho một lần gửi.
    TooMany,
}

/// Gửi một tin; khoá chống trùng `key` theo job, nên job chạy lại sau khi đứt giữa chừng không gửi hai lần.
async fn send(
    notifier: &dyn Notifier,
    tenant: &TenantContext,
    key: String,
    kind: NotificationKind,
    to: Recipient,
    page: &str,
) -> Result<Sent, Error> {
    let nothing = serde_json::json!({});
    let message = Notification::new(kind.key(), to, nothing, key).link(page);
    match notifier.notify(tenant.id(), message).await {
        Ok(_) => Ok(Sent::Done),
        Err(error) if error.code() == "notifications.group_too_large" => Ok(Sent::TooMany),
        // Không module nào liệt kê được người giữ quyền, tài khoản đã xoá: chạy lại cũng vậy. Danh sách vẫn còn đủ.
        Err(error)
            if matches!(error.kind(), ErrorKind::Validation | ErrorKind::NotFound)
                || error.code() == "notifications.group_unavailable" =>
        {
            tracing::warn!(kind = kind.key(), code = error.code(), "a content notice was not sent");
            Ok(Sent::Done)
        }
        Err(error) => Err(error),
    }
}

/// Nút có mục gửi duyệt trong `span` mà vẫn đang chờ.
async fn reviews<D: Queries>(read: &D, span: Span) -> Result<Vec<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = read.find::<EntryAi>().filter(EntryAi::REVIEW_PENDING.eq(true));
    let find = find.filter(EntryAi::REVIEW_REQUESTED_AT.gte(Some(span.from)));
    let find = find.filter(EntryAi::REVIEW_REQUESTED_AT.lt(Some(span.to)));
    let units: Vec<(Uuid,)> =
        find.select((EntryAi::ORG_ID,)).group_by(EntryAi::ORG_ID).all().await?;
    Ok(units.into_iter().map(|(unit,)| unit).collect())
}

/// Nút có lịch hỏng trong `span`.
async fn failures<D: Queries>(read: &D, span: Span) -> Result<Vec<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = read.find::<Schedule>().filter(Schedule::STATUS.eq(FAILED.to_owned()));
    let find = find.filter(Schedule::FINISHED_AT.gte(Some(span.from)));
    let find = find.filter(Schedule::FINISHED_AT.lt(Some(span.to)));
    let units: Vec<(Uuid,)> =
        find.select((Schedule::ORG_ID,)).group_by(Schedule::ORG_ID).all().await?;
    Ok(units.into_iter().map(|(unit,)| unit).collect())
}
