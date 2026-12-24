//! Báo cho người của cửa hàng: hệ thống vừa ngừng bán hàng, hay sắp ngừng.
//!
//! - **Gộp.** Lượt kiểm ghi dấu chờ ([`WAITING`]) lên từng dòng `catalog_sale_issue`, cùng transaction với việc ngừng bán. Hết lượt,
//!   [`Notices::announce`] đóng một mã lượt báo lên các dòng đang chờ bằng một câu, đếm theo nút bằng một câu nữa, rồi xếp mỗi nút một job
//!   [`TellShop`]: số câu truy vấn không theo số hàng, không ID nào vào bộ nhớ.
//! - **Không trùng, không sót.** Đánh dấu và xếp job trong một transaction: hai máy cùng chạy thì mỗi dòng chỉ thuộc một lượt báo. Job chạy lại thì
//!   `notifications` nhận ra mã lượt báo. Người bán tự ngừng bán thì dòng mất (`super::settled`), nên không có gì để báo.
//! - **Đúng người.** `notifications` tự tìm người giữ `catalog.publish` với tới ĐÚNG nút của hàng, kể cả người có quyền từ nút trên. Câu báo chỉ có số
//!   lượng, ngày và địa chỉ mở danh sách; không tên hàng nào, vì danh sách tự kiểm quyền lúc mở.
//!
//! Module `notifications` không có thì vẫn đánh dấu mà không gửi: cài nó về sau không làm bật ra chuyện cũ.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, count, min};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Duration, Timestamp};
use autoxide_notifications::api::{
    Category, Channel, HolderGroup, Notification, NotificationKind, NotificationTemplate, Notifier,
    Recipient,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::entity::{IssueProblem, STOPPED, SaleIssue, WAITING};
use super::evaluate::Flaw;
use crate::permissions::CATALOG_PUBLISH;

/// Trang quản trị mở từ thông báo. Giao diện phải có trang này (`docs/DECISIONS.md`); nó đọc `GET /sale-issues` với cùng tham số.
const PAGE: &str = "/catalog/sale-issues";
const CHANNELS: &[Channel] = &[Channel::InApp, Channel::Email];

/// Số thông báo (mỗi nút, mỗi loại một cái) của một khách trong một giờ, tính chung mọi lượt kiểm. Người có quyền ở nút trên nhận của mọi nút
/// dưới, mà core BỎ thông báo thứ 21 trong một giờ của một người. Phần còn lại giữ dấu chờ tới giờ sau, nên số hàng luôn là số lúc gửi, và
/// tách khách giữa chừng thì khách mới tự báo.
const PER_HOUR: usize = 10;
/// Bao lâu sau thì báo tiếp: hơn một giờ, để các thông báo vừa gửi đã ra khỏi cửa sổ đếm.
const NEXT: Duration = Duration::from_mins(61);

pub(crate) const PRODUCTS_STOPPED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "catalog.products_stopped",
        "Products taken off sale: {count}",
        "The system took products off sale because they no longer meet the conditions for sale: {count}. Main reasons: \
         required information or documents missing ({missing}), documents expired or withdrawn ({expired}), documents not \
         confirmed by a person ({unconfirmed}), category not in the right group of goods ({group}), sale prohibited ({banned}). \
         Open the list to see what each product lacks, complete it, then put the product on sale again. Prohibited products \
         cannot be put on sale again.",
        "Products taken off sale by the system: {count}",
    ),
)
.server_only();

pub(crate) const PRODUCTS_AT_RISK: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "catalog.products_at_risk",
        "Products about to be taken off sale: {count}, from {stop_on}",
        "The system will take products off sale unless they are fixed in time: {count}, the first on {stop_on}. Main \
         reasons: required information or documents missing ({missing}), documents expiring ({expired}), documents not confirmed \
         by a person ({unconfirmed}), category not in the right group of goods ({group}), sale to be prohibited ({banned}). Open \
         the list to see what each product lacks and by which day.",
        "Products about to be taken off sale: {count}, from {stop_on}",
    ),
)
.server_only();

/// Mã lý do chính trong các thứ khiến hàng bị ngừng vào `day`: bị cấm thì bổ sung gì cũng vô ích nên đứng đầu; chưa đúng nhóm thì chưa biết còn đòi gì.
pub(crate) fn leading(problems: &[IssueProblem], day: Date) -> Option<String> {
    let rank = |one: &IssueProblem| {
        [
            Flaw::Banned.as_str(),
            "label_group",
            "subgroup",
            Flaw::Expired.as_str(),
            Flaw::Unconfirmed.as_str(),
        ]
        .iter()
        .position(|code| *code == one.code)
        .unwrap_or(usize::MAX)
    };
    let due = problems.iter().filter(|one| one.gone_on.is_none() && one.stop_on <= day);
    due.min_by_key(|one| rank(one)).map(|one| one.code.clone())
}

/// Số hàng theo lý do chính.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Tally {
    missing: i64,
    expired: i64,
    unconfirmed: i64,
    group: i64,
    banned: i64,
}

impl Tally {
    fn add(&mut self, reason: Option<&str>, products: i64) {
        let slot = match reason {
            Some(code) if code == Flaw::Banned.as_str() => &mut self.banned,
            Some(code) if code == Flaw::Expired.as_str() => &mut self.expired,
            Some(code) if code == Flaw::Unconfirmed.as_str() => &mut self.unconfirmed,
            Some("label_group" | "subgroup") => &mut self.group,
            _ => &mut self.missing,
        };
        *slot += products;
    }

    fn total(&self) -> i64 {
        self.missing + self.expired + self.unconfirmed + self.group + self.banned
    }
}

/// Một nhóm của câu đếm: nút, trạng thái, lý do chính, số hàng, ngày ngừng sớm nhất.
type Group = (Uuid, String, Option<String>, i64, Option<Date>);

/// Báo cho người của nút `org_id` về các hàng của MỘT lượt báo. Mọi con số chốt lúc đánh dấu: job chạy lại không tính lại.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellShop {
    notice_id: Uuid,
    org_id: Uuid,
    state: String,
    /// Ngày ngừng bán sớm nhất.
    stop_on: Date,
    tally: Tally,
}

impl Job for TellShop {
    const KIND: &'static str = "catalog.tell_shop";
}

/// Báo tiếp phần vượt mức của giờ trước.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct AnnounceRest {}

impl Job for AnnounceRest {
    const KIND: &'static str = "catalog.announce_rest";
}

/// Xếp các lượt báo.
#[derive(Clone)]
pub(crate) struct Notices {
    jobs: JobQueue,
    /// Có module `notifications` hay không.
    installed: bool,
}

/// Khai hai loại thông báo và job gửi.
pub(super) fn start(context: &mut StartContext<'_>) -> Result<Notices, Error> {
    // "Nếu có", đúng cách `docs/NOTIFICATIONS.md` của core chỉ: `notifications` không khai `Manifest::provides` nên không dùng `optional` được.
    let notifier = context.require::<dyn Notifier>().ok();
    if let Some(notifier) = &notifier {
        notifier.declare(PRODUCTS_STOPPED)?;
        notifier.declare(PRODUCTS_AT_RISK)?;
    }
    let notices = Notices { jobs: context.kernel()?, installed: notifier.is_some() };
    // Đăng ký cả khi không có `notifications`: job xếp từ trước khi nó bị gỡ phải có chỗ chạy. Chạy cả khi gói của khách chỉ đọc, như lượt kiểm;
    // `notifications` là module nền nên core không giữ job gửi của nó theo gói.
    let teller = JobRegistration::new(TellShop::KIND, Arc::new(Teller { notifier }));
    context.job(teller.allowed_while_read_only())?;
    let rest = JobRegistration::new(AnnounceRest::KIND, Arc::new(notices.clone()));
    context.job(rest.allowed_while_read_only())?;
    Ok(notices)
}

/// Mã nhỏ nhất của một lượt báo lúc `at`: mã là UUIDv7, tự mang giờ.
fn first_id(at: Timestamp) -> Uuid {
    uuid::Builder::from_unix_timestamp_millis(
        u64::try_from(at.as_unix_millis()).unwrap_or_default(),
        &[0; 10],
    )
    .into_uuid()
}

/// Mã mới mang giờ của `at`, cùng đồng hồ với phép đếm ở [`first_id`].
fn new_id(at: Timestamp) -> Uuid {
    let mut random = [0; 10];
    // Phần sau giờ của một mã v7: bộ đếm và bit ngẫu nhiên, không trùng.
    random.copy_from_slice(&Uuid::now_v7().as_bytes()[6..]);
    let millis = u64::try_from(at.as_unix_millis()).unwrap_or_default();
    uuid::Builder::from_unix_timestamp_millis(millis, &random).into_uuid()
}

impl Notices {
    /// Gom các dòng đang chờ của `tenant` thành một lượt báo, tối đa [`PER_HOUR`] nút mỗi giờ; còn nữa thì hẹn lại. Không có dòng nào thì không
    /// ghi gì.
    pub(crate) async fn announce(&self, tenant: &TenantContext) -> Result<(), Error> {
        let waiting = || SaleIssue::NOTICE_ID.eq(Some(WAITING));
        if !tenant.db().read_latest().find::<SaleIssue>().filter(waiting()).exists().await? {
            return Ok(());
        }
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let now = Timestamp::now();
            let notice_id = new_id(now);
            let mut due = waiting();
            if self.installed {
                let last_hour = SaleIssue::NOTICE_ID.gte(Some(first_id(now - NEXT)));
                let sent = transaction.find::<SaleIssue>().filter(last_hour);
                let sent = sent.select((SaleIssue::NOTICE_ID, SaleIssue::ORG_ID, SaleIssue::STATE));
                let sent = sent
                    .group_by(SaleIssue::NOTICE_ID)
                    .group_by(SaleIssue::ORG_ID)
                    .group_by(SaleIssue::STATE);
                let left = PER_HOUR.saturating_sub(sent.all().await?.len());
                // Theo chữ cái, "stopped" đứng trước "warned": việc gấp đi trước.
                let find = transaction.find::<SaleIssue>().filter(waiting());
                let find = find.select((SaleIssue::STATE, SaleIssue::ORG_ID));
                let find = find.group_by(SaleIssue::STATE).group_by(SaleIssue::ORG_ID);
                let find = find.order_asc(SaleIssue::STATE).order_asc(SaleIssue::ORG_ID);
                let mut units: Vec<(String, Uuid)> = find.limit(PER_HOUR as u64 + 1).all().await?;
                if units.len() > left {
                    units.truncate(left);
                    let at = now + NEXT;
                    let key = format!("announce:{}", at.as_unix_seconds() / 60);
                    let options = EnqueueOptions::default().run_at(at).unique_key(key);
                    self.jobs.enqueue(&transaction, tenant, &AnnounceRest {}, options).await?;
                }
                let mut chosen = Cond::any();
                for (state, org_id) in units {
                    let unit = Cond::all()
                        .with(SaleIssue::STATE.eq(state))
                        .with(SaleIssue::ORG_ID.eq(org_id));
                    chosen = chosen.with(unit);
                }
                if left == 0 {
                    return transaction.commit().await;
                }
                due = Cond::all().with(due).with(chosen);
            }
            // Hai lượt cùng lúc: câu thứ hai chờ khoá dòng rồi xét lại điều kiện, dòng đã thuộc lượt kia thì bỏ qua.
            let claim =
                transaction.update::<SaleIssue>().set(SaleIssue::NOTICE_ID, Some(notice_id));
            let claimed = claim.filter(due).exec().await?;
            if self.installed && claimed > 0 {
                let find = transaction.find::<SaleIssue>();
                let find = find.filter(SaleIssue::NOTICE_ID.eq(Some(notice_id)));
                let what = (
                    SaleIssue::ORG_ID,
                    SaleIssue::STATE,
                    SaleIssue::REASON,
                    count::<SaleIssue>(),
                    min(SaleIssue::STOP_ON),
                );
                let rows = find
                    .select(what)
                    .group_by(SaleIssue::ORG_ID)
                    .group_by(SaleIssue::STATE)
                    .group_by(SaleIssue::REASON)
                    .all()
                    .await?;
                self.queue(&transaction, tenant, notice_id, rows).await?;
            }
            transaction.commit().await?;
            tracing::info!(%notice_id, claimed, "products stopped, or about to be, are being announced");
            Ok(())
        };
        tenant.db().write_with_retry(attempt).await
    }

    async fn queue(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        notice_id: Uuid,
        rows: Vec<Group>,
    ) -> Result<(), Error> {
        let mut notices: BTreeMap<(String, Uuid), TellShop> = BTreeMap::new();
        for (org_id, state, reason, products, stop_on) in rows {
            let Some(stop_on) = stop_on else { continue };
            let notice = notices.entry((state.clone(), org_id)).or_insert_with(|| TellShop {
                notice_id,
                org_id,
                state,
                stop_on,
                tally: Tally::default(),
            });
            notice.stop_on = notice.stop_on.min(stop_on);
            notice.tally.add(reason.as_deref(), products);
        }
        for notice in notices.values() {
            self.jobs.enqueue(transaction, tenant, notice, EnqueueOptions::default()).await?;
        }
        Ok(())
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for Notices {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref();
        self.announce(tenant.ok_or_else(|| Error::internal("a notice needs its tenant"))?).await
    }
}

#[cfg(test)]
impl Notices {
    /// Như lúc có module `notifications`, để test gọi thẳng nhiều lượt cùng lúc.
    pub(super) fn installed() -> Notices {
        Notices { jobs: JobQueue::new("catalog"), installed: true }
    }
}

struct Teller {
    notifier: Option<Arc<dyn Notifier>>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Teller {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(notifier) = &self.notifier else { return Ok(()) };
        let notice: TellShop =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a notice about products needs its tenant"))?;
        let kind = if notice.state == STOPPED { PRODUCTS_STOPPED } else { PRODUCTS_AT_RISK };
        let Tally { missing, expired, unconfirmed, group, banned } = &notice.tally;
        let params = json!({
            "count": notice.tally.total(),
            "stop_on": notice.stop_on.to_string(),
            "missing": missing,
            "expired": expired,
            "unconfirmed": unconfirmed,
            "group": group,
            "banned": banned,
        });
        // Người mà lệnh "mở bán" ở đúng nút này cho qua: quyền tại nút, hay từ nút trên. Người của nút khác, nút dưới thì không.
        let people = Recipient::Holders(HolderGroup::new(CATALOG_PUBLISH.name(), notice.org_id));
        let link = format!("{PAGE}?state={}&org_id={}", notice.state, notice.org_id);
        let message =
            Notification::new(kind.key(), people, params, notice.notice_id.to_string()).link(link);
        match notifier.notify(tenant.id(), message).await {
            Ok(_) => Ok(()),
            // Nút không còn, quá đông người, không có module tra người giữ quyền: gửi lại cũng vậy. Danh sách vẫn còn đủ.
            Err(error) if matches!(error.kind(), ErrorKind::Validation | ErrorKind::NotFound) => {
                tracing::error!(org_id = %notice.org_id, code = error.code(), "a notice about products off sale could not be sent");
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}
