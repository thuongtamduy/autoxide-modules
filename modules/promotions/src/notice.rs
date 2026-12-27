//! Báo người có quyền bật tắt khuyến mại, qua module `notifications` của core ("nếu có"): chương trình sắp hết hạn, và chương trình vừa hết lượt hay hết ngân sách.
//!
//! Mỗi chương trình được kể nhiều nhất một lần cho mỗi việc (`Program::told`); đổi hạn thì kể lại. Câu báo chỉ có con số: danh sách tự kiểm quyền lúc mở. Hết lượt thì báo ngay, vì
//! người mua đang thấy một khuyến mại không còn dùng được.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::{
    Category, Channel, HolderUnits, MAX_UNITS, Notification, NotificationKind,
    NotificationTemplate, Notifier, Recipient, UnitShare,
};
use modules_common::parts::Parts;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Program, status};
use crate::permissions::PROMOTIONS_PUBLISH;
use crate::uses::is_used_up;

const CHANNELS: &[Channel] = &[Channel::InApp, Channel::Email];
/// Trang quản trị mở từ thông báo; giao diện phải có trang này (`docs/DECISIONS.md`).
const PAGE: &str = "/promotions/programs";

/// Các bit của `Program::told`.
const ENDING: i32 = 1;
const USED_UP: i32 = 2;

pub(crate) const PROGRAMS_ENDING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "promotions.programs_ending",
        "Promotions that end soon: {programs}",
        "{programs} promotions of your units end within the next days. Open the list to see which, \
         and prepare the next ones in time.",
        "Promotions that end soon: {programs}",
    ),
)
.server_only();

pub(crate) const PROGRAMS_USED_UP: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "promotions.programs_used_up",
        "Promotions with no uses or money left: {programs}",
        "{programs} promotions of your units just reached their limit of uses or nearly all of their budget, so orders no longer get them. \
         Tell buyers, or pause them and raise the limit.",
        "Promotions used up: {programs}",
    ),
)
.server_only();

/// Kể về `programs` chương trình của từng nút.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Tell {
    used_up: bool,
    /// Chống gửi hai lần khi job chạy lại.
    key: String,
    units: Vec<(Uuid, i64)>,
}

impl Job for Tell {
    const KIND: &'static str = "promotions.tell";
}

#[derive(Clone)]
pub(crate) struct Notices {
    jobs: JobQueue,
    /// Có module `notifications` hay không: không ai gửi thì không đánh dấu, không xếp job.
    installed: bool,
}

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<Notices, Error> {
    let notifier = context.optional::<dyn Notifier>()?;
    let notices = Notices { jobs: context.kernel()?, installed: notifier.is_some() };
    if let Some(notifier) = &notifier {
        notifier.declare(PROGRAMS_ENDING)?;
        notifier.declare(PROGRAMS_USED_UP)?;
        let listener = Arc::new(Listener(notices.clone()));
        context.subscribe(Subscription::new("promotions.program_used_up", listener))?;
    }
    // Đăng ký cả khi không có `notifications`: job xếp từ trước khi nó bị gỡ phải có chỗ chạy.
    context.job(JobRegistration::new(Tell::KIND, Arc::new(Teller(notifier))))?;
    Ok(notices)
}

impl Notices {
    /// Kể về các chương trình hết hạn trong `days` ngày tới. Đánh dấu và xếp job trong một transaction.
    pub(crate) async fn ending_soon(&self, tenant: &TenantContext, days: i64) -> Result<(), Error> {
        if !self.installed {
            return Ok(());
        }
        let now = Timestamp::now();
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = transaction.find::<Program>();
            let find = find
                .filter(Program::STATUS.eq(status::ACTIVE.to_owned()))
                .filter(Program::STARTS_AT.lte(now))
                .filter(Program::ENDS_AT.gt(now))
                .filter(Program::ENDS_AT.lte(now + Duration::from_days(days)));
            let rows = find.for_update().order_asc(Program::ID).all().await?;
            let new = |row: &&Program| row.told & ENDING == 0;
            let rows: Vec<&Program> = rows.iter().filter(new).collect();
            // Chỉ dài vài ngày thì lúc bật đã biết ngày hết: báo ngay hôm bắt đầu là thừa.
            let long = |row: &&&Program| row.ends_at > row.starts_at + Duration::from_days(days);
            let mut units: BTreeMap<Uuid, i64> = BTreeMap::new();
            for row in rows.iter().filter(long) {
                *units.entry(row.org_id).or_default() += 1;
            }
            for row in &rows {
                mark(&transaction, row, ENDING).await?;
            }
            if !units.is_empty() {
                // Đánh dấu và xếp job trong cùng transaction nên không kể hai lần; khoá theo ngày thì lượt chạy lại trong ngày đánh dấu mà không ai được báo.
                let key = format!("ending:{}", Uuid::now_v7());
                self.tell(&transaction, tenant, false, key, units).await?;
            }
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    async fn tell(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        used_up: bool,
        key: String,
        units: BTreeMap<Uuid, i64>,
    ) -> Result<(), Error> {
        let options = EnqueueOptions::default().unique_key(format!("{}:{key}", Tell::KIND));
        let job = Tell { used_up, key, units: units.into_iter().collect() };
        self.jobs.enqueue(transaction, tenant, &job, options).await.map(drop)
    }
}

async fn mark(
    transaction: &autoxide_kernel::db::TenantTx,
    row: &Program,
    bit: i32,
) -> Result<(), Error> {
    let update = transaction.update::<Program>().set(Program::TOLD, row.told | bit);
    update.filter(Program::ID.eq(row.id)).exec().await.map(drop)
}

struct Listener(Notices);

#[autoxide_kernel::async_trait]
impl EventHandler for Listener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let id = event.payload["id"].as_str().and_then(|raw| Uuid::parse_str(raw).ok());
        let id = id.ok_or_else(|| Error::internal("an event of a promotion has no id"))?;
        let tenant = &event.tenant;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = transaction.find::<Program>().filter(Program::ID.eq(id)).for_update();
            // Một đơn vừa huỷ đã trả lại lượt, hay đã kể rồi: thôi.
            let row = find.one().await?.filter(|row| row.told & USED_UP == 0 && is_used_up(row));
            let Some(row) = row else { return Ok(()) };
            mark(&transaction, &row, USED_UP).await?;
            let key = format!("used-up:{id}:{}", row.updated_at.as_unix_micros());
            let units = BTreeMap::from([(row.org_id, 1)]);
            self.0.tell(&transaction, tenant, true, key, units).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }
}

struct Teller(Option<Arc<dyn Notifier>>);

#[autoxide_kernel::async_trait]
impl JobHandler for Teller {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.0, &job.tenant) else { return Ok(()) };
        let tell: Tell = serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        send(notifier.as_ref(), tenant, tell).await
    }
}

/// Gửi cho người bật tắt được chương trình ở các nút đó, mỗi người một tin cộng đúng các nút họ với tới.
async fn send(notifier: &dyn Notifier, tenant: &TenantContext, tell: Tell) -> Result<(), Error> {
    let kind = if tell.used_up { PROGRAMS_USED_UP } else { PROGRAMS_ENDING };
    let mut shares = tell.units;
    let read = tenant.db().read_latest();
    let units = shares.iter().map(|(unit, _)| *unit);
    let here = modules_common::scope::standing(&read, tenant, units).await?;
    shares.retain(|(unit, _)| here.contains(unit));
    let mut parts = Parts::new(&shares, MAX_UNITS);
    // Phần nào không gửi được thì các phần sau vẫn gửi; job chạy lại sau đó không gửi trùng, nhờ `key`.
    let mut failed = None;
    while let Some(part) = parts.next_part() {
        let mut people = HolderUnits::new(PROMOTIONS_PUBLISH.name());
        for (unit, programs) in &part.items {
            let share = UnitShare::new(*unit).link(format!("{PAGE}?org_id={unit}"));
            people = people.unit(share.number("programs", *programs));
        }
        let to = Recipient::HoldersAcross(people);
        let key = format!("{}:{}", tell.key, part.name);
        let message = Notification::new(kind.key(), to, serde_json::json!({}), key).link(PAGE);
        let Err(error) = notifier.notify(tenant.id(), message).await else { continue };
        if error.code() == "notifications.group_too_large" && parts.halve(&part) {
            continue;
        }
        // Server không có module liệt kê được người giữ quyền, hay riêng một nút đã quá đông: chạy lại cũng vậy.
        if !matches!(
            error.code(),
            "notifications.group_unavailable" | "notifications.group_too_large"
        ) {
            tracing::error!(kind = kind.key(), code = error.code(), %error, "a notice was not sent; the job tries again");
            failed.get_or_insert(error);
            continue;
        }
        tracing::warn!(
            code = error.code(),
            kind = kind.key(),
            "nobody was told about the promotions"
        );
    }
    failed.map_or(Ok(()), Err)
}
