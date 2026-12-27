//! Báo người có quyền, qua module `notifications` của core ("nếu có"): hàng sắp hết hay đã hết, lô sắp hay vừa hết hạn, chuyến hàng tới nơi bị lệch số, đơn mua
//! trễ hẹn.
//!
//! - **Gộp:** dòng tồn đầu tiên xuống mức thấp trong một khung giờ xếp MỘT job chạy khi hết khung; lô hết hạn báo một lần đầu ngày. Khoá của job còn
//!   giữ sau khi nó chạy xong, nên mỗi khách tối đa một tin mỗi khung.
//! - **Hỏi lại lúc gửi:** thứ đã nhập thêm trong lúc chờ thì không báo.
//! - **Ai nhận:** người làm được việc phải làm tiếp ở kho đó, kể cả quyền từ nút trên: nhập hàng, xuất bỏ (`inventory.write`), giải quyết chênh lệch
//!   (`inventory.adjust`, ở kho đi), đặt hàng (`inventory.purchase`). Mỗi người một tin, cộng đúng các nút họ với tới. Câu báo chỉ có con số: danh sách tự kiểm quyền lúc mở.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::ScopedPermission;
use autoxide_kernel::db::{Queries as _, TenantTx, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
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
use modules_common::parts::Parts;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Stock, Transfer, TransferLine, Warehouse, level};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_PURCHASE, INVENTORY_WRITE};
use crate::transfers::lines_of;

const CHANNELS: &[Channel] = &[Channel::InApp, Channel::Email];
const WINDOW: Duration = Duration::from_hours(1);
/// Chờ thêm sau khung, cho transaction ghi dở lúc đó kịp xong; cũng là đoạn xét lùi trước đầu khung. Thà kể thừa một dòng còn hơn sót.
const SLACK: Duration = Duration::from_mins(2);

/// Trang quản trị mở từ thông báo; giao diện phải có các trang này (`docs/DECISIONS.md`).
const STOCK_PAGE: &str = "/inventory/stock";
const LOTS_PAGE: &str = "/inventory/lots";
const TRANSFERS_PAGE: &str = "/inventory/transfers";
const PURCHASES_PAGE: &str = "/inventory/purchases";

pub(crate) const STOCK_LOW: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "inventory.stock_low",
        "Stock is running out: {low} low, {out} out",
        "In the last hour some goods reached their low-stock threshold or ran out in your warehouses: {low} low, {out} out of stock. \
         Open the stock list to see which, and order more or move some from another warehouse.",
        "Stock is running out: {low} low, {out} out",
    ),
)
.server_only();

pub(crate) const LOTS_EXPIRING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "inventory.lots_expiring",
        "Lots with an expiry date: {soon} expire soon, {expired} expired",
        "Some lots in your warehouses need attention: {soon} expire soon, {expired} have expired and still have goods. Expired goods are \
         no longer sold; open the list of lots to take them out.",
        "Lots: {soon} expire soon, {expired} expired",
    ),
)
.server_only();

pub(crate) const TRANSFER_DISCREPANCY: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "inventory.transfer_discrepancy",
        "A transfer arrived with a difference: {missing} missing, {extra} too many",
        "Goods you sent to another warehouse arrived with a difference: {missing} missing, {extra} too many. Open the transfer and say where the \
         difference went: found, lost, or never taken out of your stock.",
        "Transfer: {missing} missing, {extra} too many",
    ),
)
.server_only();

pub(crate) const PURCHASES_LATE: NotificationKind = NotificationKind::new(
    Category::Transactional,
    CHANNELS,
    NotificationTemplate::new(
        "inventory.purchases_late",
        "Purchases that are late: {late}",
        "{late} purchases for your warehouses should have arrived and did not. Ask the suppliers, give them a new date, or close the purchases that \
         will not come any more.",
        "Purchases that are late: {late}",
    ),
)
.server_only();

const WATCHED: [&str; 2] = ["inventory.stock_low", "inventory.stock_out"];

/// Số lô của một nút cần báo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Expiring {
    pub soon: i64,
    pub expired: i64,
}

/// Hết khung bắt đầu lúc `from` thì báo.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellLow {
    from: Timestamp,
}

impl Job for TellLow {
    const KIND: &'static str = "inventory.tell_low";
}

/// Báo về các lô được đánh dấu ngày `day`. Con số chốt lúc đánh dấu: job chạy lại không tính lại.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellExpiring {
    day: Date,
    units: Vec<(Uuid, Expiring)>,
}

impl Job for TellExpiring {
    const KIND: &'static str = "inventory.tell_expiring";
}

/// Báo về một phiếu chuyển tới nơi mà lệch số.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellTransfer {
    id: Uuid,
}

impl Job for TellTransfer {
    const KIND: &'static str = "inventory.tell_transfer";
}

/// Báo về các đơn mua được đánh dấu trễ ngày `day`.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellLate {
    day: Date,
    units: Vec<(Uuid, i64)>,
}

impl Job for TellLate {
    const KIND: &'static str = "inventory.tell_late";
}

#[derive(Clone)]
pub(crate) struct Notices {
    jobs: JobQueue,
    /// Có module `notifications` hay không: không ai gửi thì không xếp job.
    installed: bool,
}

/// Khai các loại thông báo, nghe event, đăng ký job gửi.
pub(crate) fn start(context: &mut StartContext<'_>) -> Result<Notices, Error> {
    let notifier = context.optional::<dyn Notifier>()?;
    if let Some(notifier) = &notifier {
        notifier.declare(STOCK_LOW)?;
        notifier.declare(LOTS_EXPIRING)?;
        notifier.declare(TRANSFER_DISCREPANCY)?;
        notifier.declare(PURCHASES_LATE)?;
        let odd = Arc::new(OddTransfers { jobs: context.kernel()? });
        context.subscribe(Subscription::new("inventory.transfer_changed", odd))?;
        let listener = Arc::new(Listener { jobs: context.kernel()? });
        for event in WATCHED {
            context.subscribe(Subscription::new(event, listener.clone()))?;
        }
    }
    let notices = Notices { jobs: context.kernel()?, installed: notifier.is_some() };
    // Đăng ký cả khi không có `notifications`: job xếp từ trước khi nó bị gỡ phải có chỗ chạy.
    context.job(JobRegistration::new(TellLow::KIND, Arc::new(LowTeller(notifier.clone()))))?;
    context.job(JobRegistration::new(TellExpiring::KIND, Arc::new(LotTeller(notifier.clone()))))?;
    let transfers = Arc::new(TransferTeller(notifier.clone()));
    context.job(JobRegistration::new(TellTransfer::KIND, transfers))?;
    context.job(JobRegistration::new(TellLate::KIND, Arc::new(LateTeller(notifier))))?;
    Ok(notices)
}

impl Notices {
    pub(crate) async fn lots_expiring(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        day: Date,
        units: BTreeMap<Uuid, Expiring>,
    ) -> Result<(), Error> {
        if !self.installed || units.is_empty() {
            return Ok(());
        }
        let job = TellExpiring { day, units: units.into_iter().collect() };
        let options = EnqueueOptions::default().unique_key(format!("{}:{day}", TellExpiring::KIND));
        self.jobs.enqueue(transaction, tenant, &job, options).await.map(drop)
    }

    pub(crate) async fn purchases_late(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        day: Date,
        units: Vec<(Uuid, i64)>,
    ) -> Result<(), Error> {
        if !self.installed || units.is_empty() {
            return Ok(());
        }
        let job = TellLate { day, units };
        let options = EnqueueOptions::default().unique_key(format!("{}:{day}", TellLate::KIND));
        self.jobs.enqueue(transaction, tenant, &job, options).await.map(drop)
    }
}

struct OddTransfers {
    jobs: JobQueue,
}

#[autoxide_kernel::async_trait]
impl EventHandler for OddTransfers {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let of = |side: &str| event.payload.get(side).and_then(|side| side.get("discrepancy"));
        let odd = |side: &str| of(side).and_then(|odd| odd.as_bool()).unwrap_or(false);
        if odd("before") || !odd("after") {
            return Ok(());
        }
        let id = event.payload.get("after").and_then(|after| after.get("id"));
        let id = id.and_then(|id| id.as_str()).and_then(|id| Uuid::parse_str(id).ok());
        let id = id.ok_or_else(|| Error::internal("a transfer event without its id"))?;
        let options = EnqueueOptions::default().unique_key(format!("{}:{id}", TellTransfer::KIND));
        let transaction = event.tenant.db().begin_write().await?;
        self.jobs.enqueue(&transaction, &event.tenant, &TellTransfer { id }, options).await?;
        transaction.commit().await
    }
}

struct Listener {
    jobs: JobQueue,
}

#[autoxide_kernel::async_trait]
impl EventHandler for Listener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let window = WINDOW.as_secs();
        let from = event.occurred_at.as_unix_seconds().div_euclid(window) * window;
        let from = Timestamp::from_unix_seconds(from)
            .ok_or_else(|| Error::internal("the time of an event is out of range"))?;
        let options = EnqueueOptions::default().run_at(from + WINDOW + SLACK).unique_key(format!(
            "{}:{}",
            TellLow::KIND,
            from.as_unix_seconds()
        ));
        let transaction = event.tenant.db().begin_write().await?;
        self.jobs.enqueue(&transaction, &event.tenant, &TellLow { from }, options).await?;
        transaction.commit().await
    }
}

/// Số dòng sắp hết và đã hết, theo nút, trong những dòng xuống mức đó ở khung bắt đầu lúc `from` và vẫn còn ở mức đó. Kho đã tắt thì không kể.
pub(crate) async fn still_low(
    tenant: &TenantContext,
    from: Timestamp,
) -> Result<BTreeMap<Uuid, (i64, i64)>, Error> {
    let read = tenant.db().read_latest();
    let open = read.sub(Warehouse::ID).filter(Warehouse::ACTIVE.eq(true));
    let find = read.find::<Stock>();
    let find = find
        .filter(Stock::LEVEL_AT.gte(from - SLACK))
        .filter(Stock::LEVEL_AT.lt(from + WINDOW))
        .filter(Stock::LEVEL.ne(level::IN_STOCK.to_owned()))
        // Dòng mới lập chưa có gì ra vào thì không phải là "vừa hết".
        .filter(Stock::SEQUENCE.gt(0))
        .filter(Stock::WAREHOUSE_ID.in_sub(open));
    let rows = find.select((Stock::ORG_ID, Stock::LEVEL, count::<Stock>()));
    let rows = rows.group_by(Stock::ORG_ID).group_by(Stock::LEVEL).all().await?;
    let mut units: BTreeMap<Uuid, (i64, i64)> = BTreeMap::new();
    for (org_id, level, rows) in rows {
        let unit = units.entry(org_id).or_default();
        if level == level::LOW { unit.0 = rows } else { unit.1 = rows }
    }
    Ok(units)
}

struct LowTeller(Option<Arc<dyn Notifier>>);

#[autoxide_kernel::async_trait]
impl JobHandler for LowTeller {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.0, &job.tenant) else { return Ok(()) };
        let TellLow { from } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let units = still_low(tenant, from).await?;
        let shares = units.into_iter().map(|(unit, (low, out))| {
            (unit, vec![("low", low), ("out", out)], format!("{STOCK_PAGE}?org_id={unit}"))
        });
        let key = from.as_unix_seconds().to_string();
        let what = What { kind: STOCK_LOW, page: STOCK_PAGE, holders: &INVENTORY_WRITE };
        send(notifier.as_ref(), tenant, what, &key, shares.collect()).await
    }
}

struct LotTeller(Option<Arc<dyn Notifier>>);

#[autoxide_kernel::async_trait]
impl JobHandler for LotTeller {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.0, &job.tenant) else { return Ok(()) };
        let TellExpiring { day, units } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let shares = units.into_iter().map(|(unit, lots)| {
            let numbers = vec![("soon", lots.soon), ("expired", lots.expired)];
            (unit, numbers, format!("{LOTS_PAGE}?org_id={unit}"))
        });
        let key = day.to_string();
        let what = What { kind: LOTS_EXPIRING, page: LOTS_PAGE, holders: &INVENTORY_WRITE };
        send(notifier.as_ref(), tenant, what, &key, shares.collect()).await
    }
}

struct TransferTeller(Option<Arc<dyn Notifier>>);

#[autoxide_kernel::async_trait]
impl JobHandler for TransferTeller {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.0, &job.tenant) else { return Ok(()) };
        let TellTransfer { id } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let read = tenant.db().read_latest();
        let find = read.find::<Transfer>().filter(Transfer::ID.eq(id));
        // Đã giải quyết trong lúc chờ, hay phiếu đã sang khách khác, thì thôi.
        let Some(row) = find.filter(Transfer::DISCREPANCY.eq(true)).one().await? else {
            return Ok(());
        };
        let mut lines = lines_of(&read, [id]).await?;
        let lines = lines.remove(&id).unwrap_or_default();
        let missing = lines.iter().map(TransferLine::missing).sum();
        let extra = lines.iter().map(|line| line.extra).sum();
        let numbers = vec![("missing", missing), ("extra", extra)];
        let share = (row.org_id, numbers, format!("{TRANSFERS_PAGE}/{id}"));
        let what =
            What { kind: TRANSFER_DISCREPANCY, page: TRANSFERS_PAGE, holders: &INVENTORY_ADJUST };
        send(notifier.as_ref(), tenant, what, &id.to_string(), vec![share]).await
    }
}

struct LateTeller(Option<Arc<dyn Notifier>>);

#[autoxide_kernel::async_trait]
impl JobHandler for LateTeller {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.0, &job.tenant) else { return Ok(()) };
        let TellLate { day, units } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let shares = units.into_iter().map(|(unit, late)| {
            (unit, vec![("late", late)], format!("{PURCHASES_PAGE}?org_id={unit}"))
        });
        let what =
            What { kind: PURCHASES_LATE, page: PURCHASES_PAGE, holders: &INVENTORY_PURCHASE };
        send(notifier.as_ref(), tenant, what, &day.to_string(), shares.collect()).await
    }
}

/// Phần của một nút: nút, các con số, địa chỉ mở danh sách của nó.
type Share = (Uuid, Vec<(&'static str, i64)>, String);

/// Báo gì, mở trang nào, cho người có quyền nào.
struct What {
    kind: NotificationKind,
    page: &'static str,
    holders: &'static ScopedPermission,
}

/// Gửi cho người có quyền ở các nút của `shares`. `key` chống gửi hai lần khi job chạy lại.
async fn send(
    notifier: &dyn Notifier,
    tenant: &TenantContext,
    what: What,
    key: &str,
    mut shares: Vec<Share>,
) -> Result<(), Error> {
    let What { kind, page, holders } = what;
    let read = tenant.db().read_latest();
    let units = shares.iter().map(|(unit, ..)| *unit);
    let here = modules_common::scope::standing(&read, tenant, units).await?;
    shares.retain(|(unit, ..)| here.contains(unit));
    let mut parts = Parts::new(&shares, MAX_UNITS);
    // Phần nào không gửi được thì các phần sau vẫn gửi; job chạy lại sau đó không gửi trùng, nhờ `key`.
    let mut failed = None;
    while let Some(part) = parts.next_part() {
        let mut people = HolderUnits::new(holders.name());
        for (unit, numbers, link) in &part.items {
            let share = UnitShare::new(*unit).link(link.clone());
            let share =
                numbers.iter().fold(share, |share, (name, number)| share.number(*name, *number));
            people = people.unit(share);
        }
        let to = Recipient::HoldersAcross(people);
        let key = format!("{key}:{}", part.name);
        let message = Notification::new(kind.key(), to, serde_json::json!({}), key).link(page);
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
            metrics::counter!("inventory_records_skipped_total", "work" => "notice").increment(1);
            failed.get_or_insert(error);
            continue;
        }
        tracing::warn!(code = error.code(), kind = kind.key(), "nobody was told about the stock");
    }
    failed.map_or(Ok(()), Err)
}
