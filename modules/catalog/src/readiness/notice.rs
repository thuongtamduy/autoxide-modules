//! Báo cho người của cửa hàng: hệ thống vừa ngừng bán hàng, hay sắp ngừng.
//!
//! - **Gộp.** Lượt kiểm ghi dấu chờ ([`WAITING`]) lên từng dòng `catalog_sale_issue`, cùng transaction với việc ngừng bán. Hết lượt,
//!   [`Notices::announce`] đóng một mã lượt báo lên các dòng đang chờ bằng một câu, đếm theo nút bằng một câu nữa, rồi xếp job [`TellShops`]: một
//!   cho mọi nút vừa bị ngừng bán, một cho mỗi ngày sắp ngừng. Số câu truy vấn không theo số hàng, không ID nào vào bộ nhớ.
//! - **Mỗi người một tin,** cộng đúng các nút họ với tới (`Recipient::HoldersAcross` của core). Ngày ngừng không cộng được và là chuyện của
//!   từng nút, nên tin sắp ngừng chia theo ngày: người chỉ có một nút không thấy ngày của nút khác.
//! - **Không trùng, không sót.** Đánh dấu và xếp job trong một transaction: hai máy cùng chạy thì mỗi dòng chỉ thuộc một lượt báo. Job chạy lại thì
//!   `notifications` nhận ra mã lượt báo. Người bán tự ngừng bán thì dòng mất (`super::settled`), nên không có gì để báo.
//! - **Đúng người.** `notifications` tự tìm người giữ `catalog.publish` với tới nút của hàng, kể cả người có quyền từ nút trên. Câu báo chỉ có số
//!   lượng, ngày và địa chỉ mở danh sách; không tên hàng nào, vì danh sách tự kiểm quyền lúc mở.
//!
//! Module `notifications` không có thì vẫn đánh dấu mà không gửi: cài nó về sau không làm bật ra chuyện cũ.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantTx, count, min};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Duration, Timestamp};
use autoxide_notifications::api::{
    Category, Channel, HolderUnits, MAX_UNITS, Notification, NotificationKind,
    NotificationTemplate, Notifier, Recipient, UnitShare,
};
use modules_common::parts::{Part, Parts};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::entity::{IssueProblem, STOPPED, SaleIssue, WAITING};
use super::evaluate::Flaw;
use crate::permissions::CATALOG_PUBLISH;

/// Trang quản trị mở từ thông báo. Giao diện phải có trang này (`docs/DECISIONS.md`); nó đọc `GET /sale-issues` với cùng tham số.
const PAGE: &str = "/catalog/sale-issues";
const CHANNELS: &[Channel] = &[Channel::InApp, Channel::Email];

/// Số thông báo gửi mỗi giờ của một khách, tính chung mọi lượt báo: core BỎ thông báo thứ 21 trong một giờ của một người. Chạm tới khi các chi nhánh
/// có hơn chừng này ngày ngừng khác nhau, hay khi thôi dùng nhiều giấy tờ rải rác trong một giờ; phần sau hẹn giờ kế.
const PER_HOUR: usize = 10;
/// Bao lâu sau thì gửi tiếp: hơn một giờ, để các thông báo vừa gửi đã ra khỏi cửa sổ đếm.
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

/// Một thông báo của lượt: trạng thái, ngày ngừng (hàng đã ngừng thì không có).
type Send = (String, Option<Date>);

/// Phần của một nút.
type Share = (Uuid, Tally);

/// Một nhóm của câu đếm: nút, trạng thái, lý do chính, số hàng, ngày ngừng sớm nhất.
type Group = (Uuid, String, Option<String>, i64, Option<Date>);

/// Báo về các hàng của MỘT lượt báo, ở nhiều nút. Mọi con số chốt lúc đánh dấu: job chạy lại không tính lại.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellShops {
    notice_id: Uuid,
    /// Thứ tự trong lượt, để mỗi thông báo một khoá chống trùng.
    part: usize,
    state: String,
    /// Ngày ngừng bán sớm nhất, chung cho mọi nút ở đây; hàng đã ngừng thì không có.
    stop_on: Option<Date>,
    units: Vec<Share>,
}

impl Job for TellShops {
    const KIND: &'static str = "catalog.tell_shops";
}

/// Mã lượt báo mang giờ `at` ở 48 bit đầu như mọi UUIDv7, lấy theo đồng hồ của ứng dụng, để đếm được lượt của một giờ qua bằng chính mã.
fn stamped(at: Timestamp, random: Uuid) -> Uuid {
    let millis = u128::from(at.as_unix_millis().max(0).unsigned_abs()) & 0xffff_ffff_ffff;
    Uuid::from_u128((millis << 80) | (random.as_u128() & ((1 << 80) - 1)))
}

/// Số thông báo các lượt khác đã xếp trong một giờ qua: mỗi lượt một cho hàng đã ngừng, một cho mỗi ngày sắp ngừng. Hàng đã xử lý xong thì không
/// còn dòng, nên con số có thể thiếu một chút: vẫn dưới giới hạn của core.
async fn sent_within_an_hour(
    transaction: &TenantTx,
    now: Timestamp,
    but: Uuid,
) -> Result<usize, Error> {
    let since = now.checked_sub(NEXT).unwrap_or(now);
    let find = transaction.find::<SaleIssue>().filter(SaleIssue::NOTICE_ID.ne(Some(but)));
    let find = find.filter(SaleIssue::NOTICE_ID.gt(Some(stamped(since, Uuid::nil()))));
    let find = find.filter(SaleIssue::NOTICE_ID.lte(Some(stamped(now, Uuid::max()))));
    let sends = find
        .select((SaleIssue::NOTICE_ID, SaleIssue::STATE, SaleIssue::STOP_ON))
        .group_by(SaleIssue::NOTICE_ID)
        .group_by(SaleIssue::STATE)
        .group_by(SaleIssue::STOP_ON)
        .all()
        .await?;
    let sends: BTreeSet<(Option<Uuid>, String, Option<Date>)> = sends
        .into_iter()
        .map(|(id, state, day)| (id, state.clone(), (state != STOPPED).then_some(day)))
        .collect();
    Ok(sends.len())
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
    let notifier = context.optional::<dyn Notifier>()?;
    if let Some(notifier) = &notifier {
        notifier.declare(PRODUCTS_STOPPED)?;
        notifier.declare(PRODUCTS_AT_RISK)?;
    }
    let notices = Notices { jobs: context.kernel()?, installed: notifier.is_some() };
    // Đăng ký cả khi không có `notifications`: job xếp từ trước khi nó bị gỡ phải có chỗ chạy. Chạy cả khi gói của khách chỉ đọc, như lượt kiểm;
    // `notifications` là module nền nên core không giữ job gửi của nó theo gói.
    let teller = JobRegistration::new(TellShops::KIND, Arc::new(Teller { notifier }));
    context.job(teller.allowed_while_read_only())?;
    Ok(notices)
}

impl Notices {
    /// Gom mọi dòng đang chờ của `tenant` thành một lượt báo. Không có dòng nào thì không ghi gì.
    pub(crate) async fn announce(&self, tenant: &TenantContext) -> Result<(), Error> {
        let waiting = || SaleIssue::NOTICE_ID.eq(Some(WAITING));
        if !tenant.db().read_latest().find::<SaleIssue>().filter(waiting()).exists().await? {
            return Ok(());
        }
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let now = Timestamp::now();
            let notice_id = stamped(now, Uuid::now_v7());
            // Hai lượt cùng lúc: câu thứ hai chờ khoá dòng rồi xét lại điều kiện, dòng đã thuộc lượt kia thì bỏ qua.
            let claim =
                transaction.update::<SaleIssue>().set(SaleIssue::NOTICE_ID, Some(notice_id));
            let claimed = claim.filter(waiting()).exec().await?;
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
                let sent = sent_within_an_hour(&transaction, now, notice_id).await?;
                self.queue(&transaction, tenant, notice_id, sent, rows).await?;
            }
            transaction.commit().await?;
            tracing::info!(%notice_id, claimed, "products stopped, or about to be, are being announced");
            Ok(())
        };
        tenant.db().write_with_retry(attempt).await
    }

    async fn queue(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        notice_id: Uuid,
        sent: usize,
        rows: Vec<Group>,
    ) -> Result<(), Error> {
        let mut shops: BTreeMap<(String, Uuid), (Date, Tally)> = BTreeMap::new();
        for (org_id, state, reason, products, stop_on) in rows {
            let Some(stop_on) = stop_on else { continue };
            let shop = shops.entry((state, org_id)).or_insert((stop_on, Tally::default()));
            shop.0 = shop.0.min(stop_on);
            shop.1.add(reason.as_deref(), products);
        }
        // Theo chữ cái, "stopped" đứng trước "warned": việc gấp đi trước; rồi ngày sớm trước.
        let mut sends: BTreeMap<Send, Vec<Share>> = BTreeMap::new();
        for ((state, org_id), (stop_on, tally)) in shops {
            let stop_on = (state != STOPPED).then_some(stop_on);
            sends.entry((state, stop_on)).or_default().push((org_id, tally));
        }
        let parts = sends.iter().flat_map(|((state, stop_on), units)| {
            units.chunks(MAX_UNITS).map(move |units| (state.clone(), *stop_on, units.to_vec()))
        });
        // Gom lại trước: bộ lặp còn mượn `sends` thì không đi qua được `.await` bên dưới.
        let parts: Vec<_> = parts.collect();
        let mut at = Timestamp::now();
        for _ in 0..sent / PER_HOUR {
            at = at + NEXT;
        }
        for (part, (state, stop_on, units)) in parts.into_iter().enumerate() {
            if part > 0 && (sent + part).is_multiple_of(PER_HOUR) {
                at = at + NEXT;
            }
            let job = TellShops { notice_id, part, state, stop_on, units };
            let options = EnqueueOptions::default().run_at(at);
            self.jobs.enqueue(transaction, tenant, &job, options).await?;
        }
        Ok(())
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
        let notice: TellShops =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a notice about products needs its tenant"))?;
        let kind = if notice.state == STOPPED { PRODUCTS_STOPPED } else { PRODUCTS_AT_RISK };
        let read = tenant.db().read_latest();
        let units = notice.units.iter().map(|(org_id, _)| *org_id);
        let here = modules_common::scope::standing(&read, tenant, units).await?;
        let mut units = notice.units.clone();
        units.retain(|(org_id, _)| here.contains(org_id));
        let mut parts = Parts::new(&units, MAX_UNITS);
        while let Some(part) = parts.next_part() {
            let message = notice.message(kind, &part);
            let Err(error) = notifier.notify(tenant.id(), message).await else { continue };
            if error.code() == "notifications.group_too_large" && parts.halve(&part) {
                continue;
            }
            // Nút không còn, riêng một nút đã quá đông người, không có module tra người giữ quyền: gửi lại cũng vậy. Danh sách vẫn còn đủ.
            if !matches!(error.kind(), ErrorKind::Validation | ErrorKind::NotFound) {
                return Err(error);
            }
            tracing::error!(
                units = part.items.len(),
                code = error.code(),
                "a notice about products off sale could not be sent"
            );
        }
        Ok(())
    }
}

impl TellShops {
    /// Thông báo về các nút của `part`. Người nhận là người mà lệnh "mở bán" ở nút đó cho qua: quyền tại nút, hay từ nút trên. Người của nút
    /// khác, nút dưới thì không.
    fn message(&self, kind: NotificationKind, part: &Part<Share>) -> Notification {
        let mut people = HolderUnits::new(CATALOG_PUBLISH.name());
        for (org_id, tally) in &part.items {
            let share = UnitShare::new(*org_id)
                .number("count", tally.total())
                .number("missing", tally.missing)
                .number("expired", tally.expired)
                .number("unconfirmed", tally.unconfirmed)
                .number("group", tally.group)
                .number("banned", tally.banned)
                .link(format!("{PAGE}?state={}&org_id={org_id}", self.state));
            people = people.unit(share);
        }
        let params = match self.stop_on {
            Some(day) => json!({"stop_on": day.to_string()}),
            None => json!({}),
        };
        let key = format!("{}:{}:{}", self.notice_id, self.part, part.name);
        Notification::new(kind.key(), Recipient::HoldersAcross(people), params, key)
            .link(format!("{PAGE}?state={}", self.state))
    }
}
