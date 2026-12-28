//! Việc theo lịch. Tin về một đơn thì `orders` gọi thẳng `api::Loyalty::order_changed`: core không cho nghe event của một module có thể không được cài.
//!
//! - `customers.points_reconcile`, mỗi giờ: lần đặt đã bỏ mà điểm chưa trả (máy chủ dừng giữa chừng).
//! - `customers.loyalty_day`, đầu mỗi ngày: chỉ xếp việc, là ba vòng qua hội viên (bỏ điểm quá hạn, báo điểm sắp hết hạn, xét hạng) và lượt khớp các đơn gần đây với `orders`.
//! - `customers.loyalty_round`: một chặng của một vòng (`rounds.rs`).
//! - `customers.loyalty_catch_up`: đi lại các đơn, từng chặng (`walk.rs`); đi hết mọi đơn khi module vừa chạy lại sau khi bị tắt, hay khách thuê vừa nhận dữ liệu của khách thuê khác.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::module::StartContext;
use uuid::Uuid;

use super::notice::Notices;
use super::rounds::Stretch;
use super::walk::{Leg, Walk};
use crate::service::CustomerService;

pub(crate) const RECONCILE: &str = "customers.points_reconcile";
pub(crate) const START_DAY: &str = "customers.loyalty_day";
pub(crate) const ROUND: &str = "customers.loyalty_round";
pub(crate) const CATCH_UP: &str = "customers.loyalty_catch_up";
/// Event của core, ghi ở khách thuê NHẬN dữ liệu khi lượt tách / gộp đã xong.
const MOVED: &str = "kernel.relocation_finished";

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
    context.job(JobRegistration::new(START_DAY, Arc::new(StartDay(service.clone()))))?;
    let rounds = Rounds { service: service.clone(), notices };
    context.job(JobRegistration::new(ROUND, Arc::new(rounds)))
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
        if self.0.walk_on(tenant, leg).await? || leg.walk != Walk::Booked {
            return Ok(());
        }
        self.0.walk(tenant, Leg { walk: Walk::Lost, after: Uuid::nil() }).await?;
        self.0.plan_review(tenant).await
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

struct StartDay(Arc<CustomerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for StartDay {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        self.0.drop_marks(tenant).await?;
        self.0.forget_ages(tenant).await?;
        self.0.plan_day(tenant).await
    }
}

struct Rounds {
    service: Arc<CustomerService>,
    notices: Notices,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Rounds {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let stretch: Stretch =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.service.go_round(tenant, &self.notices, stretch).await
    }
}
