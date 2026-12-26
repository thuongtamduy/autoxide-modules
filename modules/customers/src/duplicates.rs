//! Hồ sơ nghi trùng: lượt kiểm mỗi sáng, và thông báo cho người gộp được.
//!
//! Lúc ghi thì hồ sơ đã tự mang dấu (`contacts::hold`). Lượt này làm hai việc mà lúc ghi không làm được: đánh dấu hồ sơ vừa sang từ một lượt gộp khách
//! thuê (chép dòng, không qua service), và cho hồ sơ nghi trùng giữ lại email khi bên kia đã nhả nó (đổi email, bị xoá). Rồi báo MỘT tin cho mỗi
//! người có quyền gộp ở nút có hồ sơ mới nghi trùng, không nêu tên hay số lượng.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::{
    Category, Channel, HolderUnits, MAX_UNITS, Notification, NotificationKind,
    NotificationTemplate, Notifier, Recipient, UnitShare,
};
use modules_common::parts::Parts;
use uuid::Uuid;

use crate::contacts::{self, SelfTyped};
use crate::entity::{Contact, Customer};
use crate::law;
use crate::permissions::CUSTOMERS_MERGE;
use crate::text::next_version;

pub(crate) const KIND: &str = "customers.check_duplicates";
// Test chạy với lô nhỏ, để phần nhiều lô được chạy thật.
const BATCH: u64 = if cfg!(test) { 2 } else { 100 };
/// Hồ sơ nghi trùng trong khoảng này là mới: một ngày và một giờ, vì lượt hôm nay có thể chạy muộn hơn hôm qua. Thà báo thừa một lần còn hơn sót.
const NEW_WITHIN: Duration = Duration::from_hours(25);

pub(crate) const WAITING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "customers.duplicates_waiting",
        "Some customers may be recorded twice",
        "Different customer records have the same email address or phone number. Open the list and merge the ones that are the \
         same person.",
        "Some customers may be recorded twice",
    ),
)
.server_only();

/// Trang quản trị mở từ thông báo; giao diện phải có trang này (`docs/DECISIONS.md`).
const PAGE: &str = "/customers?duplicates=true";

pub(crate) fn schedule() -> Schedule {
    Schedule::daily(KIND, KIND, "07:30", "Asia/Ho_Chi_Minh")
        .for_each_tenant()
        .spread_over(StdDuration::from_secs(1800))
}

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    let notifier = context.optional::<dyn Notifier>()?;
    if let Some(notifier) = &notifier {
        notifier.declare(WAITING)?;
    }
    context.job(JobRegistration::new(KIND, Arc::new(Checker { notifier })))
}

struct Checker {
    notifier: Option<Arc<dyn Notifier>>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Checker {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        check(tenant).await?;
        let Some(notifier) = &self.notifier else { return Ok(()) };
        let units = newly_waiting(tenant).await?;
        if units.is_empty() {
            return Ok(());
        }
        tell(notifier.as_ref(), tenant, units).await
    }
}

/// Tính lại dấu nghi trùng của mọi hồ sơ đang mang dấu, hay ghi email / số mà không giữ nó.
pub(crate) async fn check(tenant: &TenantContext) -> Result<(), Error> {
    let db = tenant.db();
    let mut after = Uuid::nil();
    loop {
        let read = db.read_latest();
        let unheld = |kind: &'static str| {
            let held = read.sub(Contact::CUSTOMER_ID).filter(Contact::KIND.eq(kind.to_owned()));
            !Customer::ID.exists_in(held, Contact::CUSTOMER_ID)
        };
        let doubtful = Cond::any()
            .with(Customer::DUPLICATE_SINCE.is_not_null())
            .with(Cond::all().with(Customer::EMAIL.is_not_null()).with(unheld(contacts::EMAIL)))
            .with(Cond::all().with(Customer::PHONE.is_not_null()).with(unheld(contacts::PHONE)));
        let find = read.find::<Customer>().filter(Customer::ID.gt(after)).filter(doubtful);
        let ids: Vec<(Uuid,)> =
            find.order_asc(Customer::ID).limit(BATCH).select((Customer::ID,)).all().await?;
        let Some((last,)) = ids.last() else { return Ok(()) };
        after = *last;
        let ids = &ids;
        db.write_with_retry(|| async { settle(tenant, ids).await }).await?;
    }
}

async fn settle(tenant: &TenantContext, ids: &[(Uuid,)]) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    let rows = transaction.find::<Customer>().filter(Customer::ID.is_in(ids.iter().map(|id| id.0)));
    for row in rows.for_update().order_asc(Customer::ID).all().await? {
        let (email, phone) = (row.email.as_ref(), row.phone.as_ref());
        // Hồ sơ có tài khoản mà không giữ email của mình: coi như tự gõ, vì không còn dấu nào nói ai đã kiểm.
        let typed = if row.user_id.is_some() { SelfTyped::YES } else { SelfTyped::NO };
        let taken = contacts::hold(&transaction, tenant, row.id, email, phone, typed).await?;
        let duplicate = !taken.is_empty();
        if duplicate == row.duplicate_since.is_some() {
            continue;
        }
        transaction
            .update::<Customer>()
            .set(Customer::DUPLICATE_SINCE, duplicate.then(Timestamp::now))
            .set(Customer::UPDATED_AT, next_version(row.updated_at))
            .filter(Customer::ID.eq(row.id))
            .exec()
            .await?;
    }
    transaction.commit().await
}

/// Các nút có hồ sơ mới nghi trùng.
async fn newly_waiting(tenant: &TenantContext) -> Result<BTreeSet<Uuid>, Error> {
    let read = tenant.db().read_latest();
    let new = Customer::DUPLICATE_SINCE.gte(Some(Timestamp::now() - NEW_WITHIN));
    let units: Vec<(Uuid,)> = read
        .find::<Customer>()
        .filter(new)
        .select((Customer::ORG_ID,))
        .group_by(Customer::ORG_ID)
        .all()
        .await?;
    Ok(units.into_iter().map(|(unit,)| unit).collect())
}

async fn tell(
    notifier: &dyn Notifier,
    tenant: &TenantContext,
    units: BTreeSet<Uuid>,
) -> Result<(), Error> {
    let units = modules_common::scope::standing(&tenant.db().read_latest(), tenant, units).await?;
    let mut parts = Parts::new(&units, MAX_UNITS);
    while let Some(part) = parts.next_part() {
        let people =
            part.items.iter().fold(HolderUnits::new(CUSTOMERS_MERGE.name()), |all, unit| {
                all.unit(UnitShare::new(*unit))
            });
        // Khoá theo ngày: job chạy lại sau khi đứt giữa chừng không gửi hai lần.
        let key = format!("{}:{}", law::today(), part.name);
        let recipient = Recipient::HoldersAcross(people);
        let sent = Notification::new(WAITING.key(), recipient, serde_json::json!({}), key);
        if let Err(error) = notifier.notify(tenant.id(), sent.link(PAGE)).await {
            if error.code() == "notifications.group_too_large" && parts.halve(&part) {
                continue;
            }
            // Server không có module liệt kê được người giữ quyền, hay riêng một nút đã quá đông: chạy lại cũng vậy.
            let hopeless = ["notifications.group_unavailable", "notifications.group_too_large"];
            if !hopeless.contains(&error.code()) {
                return Err(error);
            }
            tracing::warn!(code = error.code(), "nobody was told about duplicate customers");
        }
    }
    Ok(())
}
