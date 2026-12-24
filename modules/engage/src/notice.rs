//! Báo người có quyền rằng có việc chờ họ, qua module `notifications` của core ("nếu có"): bài form mới, bình luận chờ duyệt hay bị báo vi
//! phạm, đợt gửi bản tin tự dừng.
//!
//! - **Gộp theo khung giờ:** event đầu tiên của một khung ([`Queue::window`]) xếp MỘT job chạy khi hết khung; khoá của job còn giữ sau khi nó
//!   chạy xong, nên mỗi khách tối đa một lượt báo mỗi khung. Không cần bảng ghi nhớ nào.
//! - **Nghe event chứ không xếp job trong transaction ghi:** người gửi form, viết bình luận không phải chờ khoá của job chung.
//! - **Hỏi lại lúc gửi:** việc đã có người làm xong thì không báo.
//! - **Ai nhận:** người giữ quyền XỬ LÝ. Một nút có việc thì đúng những người qua được phép kiểm quyền ở nút đó. Nhiều nút cùng có việc thì mỗi nút,
//!   và mỗi nút trên chúng, một nhóm chỉ tính quyền giao ĐÚNG ở đó: người quản lý cả chuỗi nhận một tin, không phải một tin cho mỗi website
//!   (giới hạn của cách này: `docs/DECISIONS.md`).
//! - **Câu báo không nêu tên, chữ hay số lượng:** quyền xem từng thứ chỉ kiểm được khi mở danh sách.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::{
    Category, Channel, HolderGroup, Notification, NotificationKind, NotificationTemplate, Notifier,
    Recipient,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::comments::entity::{Comment, Report, report_status, status};
use crate::forms::{NEW, SubmissionRow};
use crate::newsletter::entity::{Campaign, campaign_status};
use crate::permissions::{COMMENTS_MODERATE, FORMS_REVIEW, NEWSLETTER_SEND};

/// Job chờ thêm chừng này sau khi hết khung, cho transaction đang ghi dở lúc đó kịp xong. Cũng là đoạn xét lùi trước đầu khung: giờ của dòng lấy
/// sớm hơn giờ của event một chút, nên việc ghi sát ranh giới có event ở khung sau. Thà báo thừa một lần còn hơn sót.
const SLACK: Duration = Duration::from_mins(2);

/// Chỉ trong hộp thư ứng dụng: form đã có thư riêng cho từng bài, kèm câu trả lời (`forms/notify.rs`).
pub(crate) const SUBMISSIONS: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "engage.submissions_waiting",
        "New messages from the website",
        "Visitors sent new messages through the forms of the website, and nobody has read them yet. Open the inbox of the \
         forms to answer them.",
        "New messages from the website",
    ),
)
.server_only();

pub(crate) const COMMENTS: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "engage.comments_waiting",
        "Comments are waiting for a decision",
        "Readers wrote comments that wait for approval, or reported comments that may break the law. A report has a deadline: \
         open the list and decide.",
        "Comments are waiting for a decision",
    ),
)
.server_only();

pub(crate) const CAMPAIGNS: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "engage.campaigns_stopped",
        "A newsletter was not fully sent",
        "The system stopped a newsletter before it reached everyone. Nothing more is sent until a person looks at it: open the \
         newsletter to see why, then send it again or cancel it.",
        "A newsletter was not fully sent",
    ),
)
.server_only();

/// Loại việc chờ người làm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Queue {
    Submissions,
    Comments,
    Campaigns,
}

impl Queue {
    fn of(event: &str) -> Option<Queue> {
        match event {
            "engage.form_submission_received" => Some(Queue::Submissions),
            "engage.comment_submitted" | "engage.comment_edited" | "engage.comment_reported" => {
                Some(Queue::Comments)
            }
            "engage.newsletter_campaign_changed" => Some(Queue::Campaigns),
            _ => None,
        }
    }

    fn key(self) -> &'static str {
        self.kind().key()
    }

    fn kind(self) -> NotificationKind {
        match self {
            Queue::Submissions => SUBMISSIONS,
            Queue::Comments => COMMENTS,
            Queue::Campaigns => CAMPAIGNS,
        }
    }

    /// Báo cáo bình luận có hạn xử lý 48 giờ (`comments/law.rs`) nên gộp theo giờ, không theo ngày. Đợt gửi dừng giữa chừng thì người ta đang chờ thư:
    /// gộp ngắn, chỉ để một lượt tách khách dừng nhiều đợt không thành nhiều tin.
    fn window(self) -> Duration {
        match self {
            Queue::Submissions | Queue::Comments => Duration::from_hours(1),
            Queue::Campaigns => Duration::from_mins(10),
        }
    }

    /// Quyền của người làm được việc đó. Chỉ MỘT quyền: gửi cho hai quyền thì người giữ cả hai nhận hai tin.
    fn permission(self) -> &'static str {
        match self {
            Queue::Submissions => FORMS_REVIEW.name(),
            Queue::Comments => COMMENTS_MODERATE.name(),
            Queue::Campaigns => NEWSLETTER_SEND.name(),
        }
    }

    /// Trang quản trị mở từ thông báo; giao diện phải có trang này (`docs/DECISIONS.md`).
    fn page(self) -> &'static str {
        match self {
            Queue::Submissions => "/engage/form-submissions?status=new",
            Queue::Comments => "/engage/comments/queue",
            Queue::Campaigns => "/engage/newsletter/campaigns",
        }
    }
}

const WATCHED: [&str; 5] = [
    "engage.form_submission_received",
    "engage.comment_submitted",
    "engage.comment_edited",
    "engage.comment_reported",
    "engage.newsletter_campaign_changed",
];

/// Hết khung bắt đầu lúc `from` thì báo.
#[derive(Debug, Serialize, Deserialize)]
struct TellWaiting {
    queue: Queue,
    from: Timestamp,
}

impl Job for TellWaiting {
    const KIND: &'static str = KIND;
}

pub(crate) const KIND: &str = "engage.tell_waiting";

struct Listener {
    jobs: JobQueue,
}

#[autoxide_kernel::async_trait]
impl EventHandler for Listener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(queue) = Queue::of(&event.name) else { return Ok(()) };
        // Đợt gửi đổi trạng thái theo tay người thì không ai cần được báo; hệ thống dừng nó thì chỉ là hai trạng thái này.
        if queue == Queue::Campaigns
            && ![campaign_status::PAUSED, campaign_status::FAILED]
                .contains(&event.payload["status"].as_str().unwrap_or_default())
        {
            return Ok(());
        }
        let window = queue.window().as_secs();
        let from = event.occurred_at.as_unix_seconds().div_euclid(window) * window;
        let from = Timestamp::from_unix_seconds(from)
            .ok_or_else(|| Error::internal("the time of an event is out of range"))?;
        let options = EnqueueOptions::default()
            .run_at(from + queue.window() + SLACK)
            .unique_key(format!("{}:{}", queue.key(), from.as_unix_seconds()));
        let transaction = event.tenant.db().begin_write().await?;
        let job = TellWaiting { queue, from };
        self.jobs.enqueue(&transaction, &event.tenant, &job, options).await?;
        transaction.commit().await
    }
}

/// Khai các loại thông báo, nghe event, đăng ký job. Chạy cả khi khách chỉ đọc: hạn xử lý báo cáo không dừng theo gói dịch vụ.
pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    // "Nếu có", đúng cách `docs/NOTIFICATIONS.md` của core chỉ: `notifications` không khai `Manifest::provides` nên không dùng `optional` được.
    let notifier = context.require::<dyn Notifier>().ok();
    if let Some(notifier) = &notifier {
        for kind in [SUBMISSIONS, COMMENTS, CAMPAIGNS] {
            notifier.declare(kind)?;
        }
        // Không có ai gửi thì không xếp job: hàng đợi của khách không có gì thừa.
        let listener = Arc::new(Listener { jobs: context.kernel()? });
        for event in WATCHED {
            let watched = Subscription::new(event, listener.clone());
            context.subscribe(watched.allowed_while_read_only())?;
        }
    }
    // Đăng ký cả khi không có `notifications`: job xếp từ trước khi nó bị gỡ phải có chỗ chạy.
    let teller = JobRegistration::new(KIND, Arc::new(Teller { notifier }));
    context.job(teller.allowed_while_read_only())
}

struct Teller {
    notifier: Option<Arc<dyn Notifier>>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Teller {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.notifier, &job.tenant) else { return Ok(()) };
        let TellWaiting { queue, from } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let units = waiting(tenant, queue, from).await?;
        // Mọi việc đã xong trong lúc chờ gộp.
        if units.is_empty() {
            return Ok(());
        }
        for holders in groups(tenant, queue.permission(), units).await? {
            // Khoá theo khung: job chạy lại sau khi đứt giữa chừng không gửi hai lần.
            let notification = Notification::new(
                queue.key(),
                Recipient::Holders(holders),
                serde_json::json!({}),
                from.as_unix_seconds().to_string(),
            );
            let notification = notification.link(queue.page());
            if let Err(error) = notifier.notify(tenant.id(), notification).await {
                // Server không có module liệt kê được người giữ quyền, hay nhóm quá đông: chạy lại cũng vậy.
                if matches!(
                    error.code(),
                    "notifications.group_unavailable" | "notifications.group_too_large"
                ) {
                    tracing::warn!(
                        code = error.code(),
                        queue = queue.key(),
                        "nobody was told that something waits"
                    );
                    continue;
                }
                return Err(error);
            }
        }
        Ok(())
    }
}

/// Các nút có việc tới trong khung bắt đầu lúc `from` mà vẫn còn chờ.
pub(crate) async fn waiting(
    tenant: &TenantContext,
    queue: Queue,
    from: Timestamp,
) -> Result<BTreeSet<Uuid>, Error> {
    let (from, until) = (from - SLACK, from + queue.window());
    let read = tenant.db().read_latest();
    let units: Vec<(Uuid,)> = match queue {
        Queue::Submissions => {
            let new = Cond::all()
                .with(SubmissionRow::STATUS.eq(NEW.to_owned()))
                .with(SubmissionRow::CREATED_AT.gte(from))
                .with(SubmissionRow::CREATED_AT.lt(until));
            let find = read.find::<SubmissionRow>().filter(new).select((SubmissionRow::ORG_ID,));
            find.group_by(SubmissionRow::ORG_ID).all().await?
        }
        Queue::Comments => {
            // Mốc là lần đổi cuối: bình luận cũ vừa bị sửa hay vừa bị ẩn vì báo cáo cũng là việc mới.
            let held = Cond::all()
                .with(Comment::STATUS.eq(status::PENDING.to_owned()))
                .with(Comment::UPDATED_AT.gte(from))
                .with(Comment::UPDATED_AT.lt(until));
            let find = read.find::<Comment>().filter(held).select((Comment::ORG_ID,));
            let mut units = find.group_by(Comment::ORG_ID).all().await?;
            let open = Cond::all()
                .with(Report::STATUS.eq(report_status::OPEN.to_owned()))
                .with(Report::CREATED_AT.gte(from))
                .with(Report::CREATED_AT.lt(until));
            let find = read.find::<Report>().filter(open).select((Report::ORG_ID,));
            units.extend(find.group_by(Report::ORG_ID).all().await?);
            units
        }
        Queue::Campaigns => {
            // Có mã lỗi là hệ thống dừng; người bấm tạm dừng thì không có.
            let stopped = [campaign_status::PAUSED, campaign_status::FAILED].map(str::to_owned);
            let stopped = Cond::all()
                .with(Campaign::STATUS.is_in(stopped))
                .with(Campaign::ERROR_CODE.is_not_null())
                .with(Campaign::UPDATED_AT.gte(from))
                .with(Campaign::UPDATED_AT.lt(until));
            let find = read.find::<Campaign>().filter(stopped).select((Campaign::ORG_ID,));
            find.group_by(Campaign::ORG_ID).all().await?
        }
    };
    Ok(units.into_iter().map(|(unit,)| unit).collect())
}

/// Các nhóm người nhận khi `units` có việc.
async fn groups(
    tenant: &TenantContext,
    permission: &str,
    mut units: BTreeSet<Uuid>,
) -> Result<Vec<HolderGroup>, Error> {
    if let (1, Some(only)) = (units.len(), units.first()) {
        return Ok(vec![HolderGroup::new(permission, *only)]);
    }
    let below: Vec<OrgId> = units.iter().copied().map(OrgId::from_uuid).collect();
    let above = OrgTree::ancestors_of(&tenant.db().read_latest(), tenant.id(), &below).await?;
    units.extend(above.into_iter().map(|(_, ancestor)| ancestor.as_uuid()));
    units.insert(root_of(tenant.id()).as_uuid());
    let group = |unit| HolderGroup::new(permission, unit).not_inherited();
    Ok(units.into_iter().map(group).collect())
}
