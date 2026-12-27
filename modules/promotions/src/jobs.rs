//! Việc theo lịch và theo event của module khác.
//!
//! - `promotions.reconcile`, mỗi giờ: lần đặt đã bỏ mà lượt chưa trả (máy chủ dừng giữa chừng).
//! - `promotions.start_day`, mỗi ngày: khớp mọi lượt đang giữ với đơn của nó, bỏ dấu cũ, báo chương trình sắp hết hạn.
//! - Event của `orders`: đơn thành, giao xong, huỷ.
//! - Sau tách / gộp khách: khớp lại, và làm nốt các lần sinh mã còn dở.
//! - `promotions.catch_up`: module vừa chạy lại sau khi bị tắt (cả khi gói của khách không có nó): khớp lại những gì các event đã lỡ nói.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::notice::Notices;
use crate::people::MatchBuyers;
use crate::service::{PromotionService, day_of};

pub(crate) const RECONCILE: &str = "promotions.reconcile";
pub(crate) const START_DAY: &str = "promotions.start_day";
pub(crate) const CATCH_UP: &str = "promotions.catch_up";

/// Event của `orders` làm đổi một lượt dùng.
pub(crate) const ORDER_EVENTS: [&str; 4] = [
    "orders.order_placed",
    "orders.order_delivered",
    "orders.order_completed",
    "orders.order_cancelled",
];

pub(crate) fn schedules() -> [Schedule; 2] {
    [
        Schedule::new(RECONCILE, RECONCILE, std::time::Duration::from_secs(3600)).for_each_tenant(),
        Schedule::daily(START_DAY, START_DAY, "00:30", "Asia/Ho_Chi_Minh")
            .for_each_tenant()
            .spread_over(std::time::Duration::from_secs(1800)),
    ]
}

/// Khớp toàn bộ sổ của khách với `orders`.
pub(crate) async fn check_all(
    service: &PromotionService,
    tenant: &TenantContext,
) -> Result<(), Error> {
    service.check_orders(tenant, true).await?;
    service.align_uses(tenant).await
}

pub(crate) struct Reconcile(pub(crate) Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Reconcile {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        self.0.check_orders(tenant, false).await
    }
}

pub(crate) struct CatchUp(pub(crate) Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl JobHandler for CatchUp {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        check_all(&self.0, tenant).await?;
        self.0.match_buyers(tenant, MatchBuyers::default()).await
    }
}

/// Loại job mà core tự xếp khi module chạy lại; module tự xếp thêm sau tách / gộp.
#[derive(Debug, Serialize, Deserialize)]
struct Again {}

impl Job for Again {
    const KIND: &'static str = CATCH_UP;
}

impl PromotionService {
    /// Xếp một lượt khớp lại cả sổ.
    async fn catch_up(&self, tenant: &TenantContext) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        self.jobs.enqueue(&transaction, tenant, &Again {}, EnqueueOptions::default()).await?;
        transaction.commit().await
    }
}

pub(crate) struct StartDay {
    pub(crate) service: Arc<PromotionService>,
    pub(crate) notices: Notices,
}

#[autoxide_kernel::async_trait]
impl JobHandler for StartDay {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        // Việc nào cũng chạy dù việc trước hỏng; rồi mới báo lỗi đầu tiên để core chạy lại cả lượt.
        let checked = check_all(&self.service, tenant).await;
        let resumed = self.service.resume_batches(tenant).await;
        let dropped = self.service.drop_marks(tenant).await;
        let settled = self.service.settle_settings(tenant, false).await;
        // Mỗi tuần một lần khớp người mua trên cả sổ: đơn bỏ dấu người mua muộn (khi nó đóng) thì sổ này cũng phải bỏ.
        let matched = match weekly(Timestamp::now()) {
            true => self.service.match_buyers(tenant, MatchBuyers::default()).await,
            false => Ok(()),
        };
        let told = self.notices.ending_soon(tenant, self.service.config.notice_days).await;
        checked.and(resumed).and(dropped).and(settled).and(matched).and(told)
    }
}

/// Chủ nhật, giờ Việt Nam.
fn weekly(now: Timestamp) -> bool {
    day_of(now).format("%u") == "7"
}

/// Một đơn đổi trạng thái.
pub(crate) struct OrderChanged(pub(crate) Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl EventHandler for OrderChanged {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let id = event.payload["after"]["id"].as_str().and_then(|raw| Uuid::parse_str(raw).ok());
        let id = id.ok_or_else(|| Error::internal("an event of an order has no id"))?;
        self.0.order_changed(&event.tenant, id).await
    }
}

/// Khách vừa nhận dữ liệu của khách khác. Event và job chưa chạy ở khách cũ không sang cùng.
pub(crate) struct Moved(pub(crate) Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Moved {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.0.resume_batches(&event.tenant).await?;
        self.0.settle_settings(&event.tenant, true).await?;
        // Phần đi hết cả sổ thì làm trong job: một event không được chạy quá lâu.
        self.0.catch_up(&event.tenant).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moi_tuan_mot_lan() {
        let at = |raw: &str| Timestamp::parse_rfc3339(raw).unwrap();
        // 23/8/2026 là Chủ nhật; 17 giờ UTC hôm trước là 0 giờ ở Việt Nam.
        assert!(weekly(at("2026-08-22T17:30:00Z")) && !weekly(at("2026-08-22T16:30:00Z")));
        assert!(!weekly(at("2026-08-23T17:30:00Z")));
    }
}
