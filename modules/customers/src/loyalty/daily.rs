//! Việc theo lịch. Tin về một đơn thì `orders` gọi thẳng `api::Loyalty::order_changed`: core không cho nghe event của một module có thể không được cài.
//!
//! - `customers.points_reconcile`, mỗi giờ: lần đặt đã bỏ mà điểm chưa trả (máy chủ dừng giữa chừng).
//! - `customers.loyalty_day`, đầu mỗi ngày: bỏ điểm quá hạn, xét hạng, báo điểm sắp hết hạn, và xếp lượt khớp các đơn gần đây với `orders`.
//! - `customers.loyalty_catch_up`: đi lại các đơn, từng chặng (`walk.rs`); đi hết mọi đơn khi module vừa chạy lại sau khi bị tắt, hay khách thuê vừa nhận dữ liệu của khách thuê khác.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler, Subscription};
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::book::Book;
use super::entity::{Bucket, Member};
use super::notice::Notices;
use super::program::rules_on;
use super::walk::{Leg, Walk};
use crate::entity::Customer;
use crate::law::today;
use crate::service::CustomerService;

pub(crate) const RECONCILE: &str = "customers.points_reconcile";
pub(crate) const START_DAY: &str = "customers.loyalty_day";
pub(crate) const CATCH_UP: &str = "customers.loyalty_catch_up";
/// Event của core, ghi ở khách thuê NHẬN dữ liệu khi lượt tách / gộp đã xong.
const MOVED: &str = "kernel.relocation_finished";
// Test chạy với lô nhỏ, để phần nhiều lô được chạy thật.
const BATCH: u64 = if cfg!(test) { 2 } else { 200 };

pub(crate) fn schedules() -> [Schedule; 2] {
    [
        Schedule::new(RECONCILE, RECONCILE, StdDuration::from_secs(3600)).for_each_tenant(),
        Schedule::daily(START_DAY, START_DAY, "00:10", "Asia/Ho_Chi_Minh")
            .for_each_tenant()
            .spread_over(StdDuration::from_secs(1800)),
    ]
}

pub(crate) fn start(
    context: &mut StartContext<'_>,
    service: &Arc<CustomerService>,
    notices: Notices,
) -> Result<(), Error> {
    let moved = Subscription::new(MOVED, Arc::new(Moved(service.clone())));
    context.subscribe(moved.allowed_while_read_only())?;
    context.job(JobRegistration::new(RECONCILE, Arc::new(Reconcile(service.clone()))))?;
    context.job(JobRegistration::new(CATCH_UP, Arc::new(CatchUp(service.clone()))))?;
    let start_day = StartDay { service: service.clone(), notices };
    context.job(JobRegistration::new(START_DAY, Arc::new(start_day)))
}

struct Moved(Arc<CustomerService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Moved {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Đi hết mọi đơn thì làm trong job: một event không được chạy quá lâu.
        self.0.plan_walk(&event.tenant, Walk::Everything).await
    }
}

struct CatchUp(Arc<CustomerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for CatchUp {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        // Core xếp job này với thân rỗng (`null`): đi từ đầu.
        let leg: Option<Leg> =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let leg = leg.unwrap_or_default();
        if self.0.walk_on(tenant, leg).await? || leg.walk != Walk::Everything {
            return Ok(());
        }
        self.0.walk(tenant, Leg { walk: Walk::Lost, after: Uuid::nil() }).await?;
        self.0.review_everyone(tenant).await
    }
}

struct Reconcile(Arc<CustomerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Reconcile {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        // Lần đặt nào xử lý rồi thì không còn trong danh sách, nên giờ sau đi từ đầu là đi phần còn lại.
        self.0.walk(tenant, Leg { walk: Walk::Lost, after: Uuid::nil() }).await.map(drop)
    }
}

struct StartDay {
    service: Arc<CustomerService>,
    notices: Notices,
}

#[autoxide_kernel::async_trait]
impl JobHandler for StartDay {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        // Việc nào cũng chạy dù việc trước hỏng; rồi mới báo lỗi đầu tiên để core chạy lại cả lượt.
        let expired = self.service.expire_points(tenant).await;
        let reviewed = self.service.review_everyone(tenant).await;
        let dropped = self.service.drop_marks(tenant).await;
        let told = self.notices.expiring_soon(tenant).await;
        expired.and(reviewed).and(dropped).and(told)?;
        // Sau cùng, để lượt chạy lại vì việc trên hỏng không xếp thêm.
        self.service.plan_walk(tenant, Walk::Recent).await
    }
}

impl CustomerService {
    /// Bỏ điểm đã quá hạn của mọi khách.
    pub(crate) async fn expire_points(&self, tenant: &TenantContext) -> Result<(), Error> {
        let today = today();
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Bucket>().filter(Bucket::POINTS.gt(0));
            let find = find.filter(Bucket::EXPIRES_ON.lt(today));
            let find = find.filter(Bucket::CUSTOMER_ID.gt(after));
            let find = find.select((Bucket::CUSTOMER_ID,)).group_by(Bucket::CUSTOMER_ID);
            let found = find.order_asc(Bucket::CUSTOMER_ID).limit(BATCH).all().await?;
            let Some((last,)) = found.last() else { return Ok(()) };
            after = *last;
            for (id,) in &found {
                let attempt = || async move {
                    let transaction = tenant.db().begin_write().await?;
                    let find = transaction.find::<Customer>().filter(Customer::ID.eq(*id));
                    let Some(customer) = find.for_update().one().await? else { return Ok(()) };
                    let actor = Actor::system();
                    // Mở sổ là bỏ điểm quá hạn.
                    let book = Book::open(&transaction, tenant, &actor, customer.id, today).await?;
                    let Some(book) = book else { return Ok(()) };
                    let (change, member) = book.close().await?;
                    let told = (change, member.points);
                    self.tell_points(&transaction, tenant, actor, &customer, told, None).await?;
                    transaction.commit().await
                };
                tenant.db().write_with_retry(attempt).await?;
            }
        }
    }

    /// Xét hạng của ai hết hạn giữ, và của mọi người khi quy tắc vừa đổi.
    pub(crate) async fn review_everyone(&self, tenant: &TenantContext) -> Result<(), Error> {
        let today = today();
        let Some(rules) = rules_on(&tenant.db().read_latest(), today).await? else {
            return Ok(());
        };
        let rules = &rules;
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let due = Cond::any()
                .with(Member::TIER_UNTIL.lt(Some(today)))
                .with(Member::REVIEWED_VERSION.is_null())
                .with(Member::REVIEWED_VERSION.ne(Some(rules.version.id)));
            let find = read.find::<Member>().filter(Member::LEFT_AT.is_null()).filter(due);
            let find = find.filter(Member::CUSTOMER_ID.gt(after));
            let find = find.order_asc(Member::CUSTOMER_ID).limit(BATCH);
            let found = find.select((Member::CUSTOMER_ID,)).all().await?;
            let Some((last,)) = found.last() else { return Ok(()) };
            after = *last;
            for (id,) in &found {
                let attempt = || async move {
                    let transaction = tenant.db().begin_write().await?;
                    let find = transaction.find::<Customer>().filter(Customer::ID.eq(*id));
                    let Some(customer) = find.for_update().one().await? else { return Ok(()) };
                    let find = transaction.find::<Member>().filter(Member::CUSTOMER_ID.eq(*id));
                    let Some(member) = find.one().await? else { return Ok(()) };
                    self.review_member(&transaction, tenant, &customer, member, rules, today)
                        .await?;
                    transaction.commit().await
                };
                tenant.db().write_with_retry(attempt).await?;
            }
        }
    }
}
