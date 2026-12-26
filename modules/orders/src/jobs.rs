//! Job của module: huỷ đơn quá hạn đúng phút, làm tiếp việc còn dở, và lượt dọn đầu ngày.
//!
//! - `orders.expire_due`: mỗi đơn có hạn xếp một job cho phút nó hết hạn; job chạy xong tự xếp lượt cho đơn hết hạn kế tiếp.
//! - `orders.reconcile`: mười lăm phút một lần, cho từng khách: lần đặt bỏ dở, việc với kho chưa xong, khoản hoàn qua cổng chưa rõ kết quả. Lệnh nào cũng tự làm hết việc
//!   của nó; job này chỉ dành cho lúc máy chủ dừng giữa chừng.
//! - `orders.start_day`: giỏ cũ, gia hạn giữ hàng cho đơn không có hạn, đơn tự hoàn tất, dữ liệu cá nhân tới hạn xoá, và mọi đơn quá hạn, phòng khi một job đã mất.

use std::sync::Arc;

use autoxide_kernel::db::{Executor, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue, Schedule};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::checkout::ABANDONED;
use crate::entity::{Order, Return, status, stock};
use crate::law;
use crate::service::{OrderService, Right, Who};
use crate::settings;
use crate::stock::RENEW;

pub(crate) const RECONCILE: &str = "orders.reconcile";
pub(crate) const START_DAY: &str = "orders.start_day";
const MINUTE: i64 = 60;
const BATCH: u64 = 100;
/// Việc với kho dở quá chừng này thì không còn lệnh nào đang làm nó nữa.
const STUCK: Duration = Duration::from_mins(2);

/// Huỷ mọi đơn của khách đã quá hạn lúc job chạy.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ExpireDue {}

impl Job for ExpireDue {
    const KIND: &'static str = "orders.expire_due";
}

pub(crate) fn schedules() -> [Schedule; 2] {
    [
        Schedule::new(RECONCILE, RECONCILE, std::time::Duration::from_secs(900)).for_each_tenant(),
        Schedule::daily(START_DAY, START_DAY, "00:20", "Asia/Ho_Chi_Minh")
            .for_each_tenant()
            .spread_over(std::time::Duration::from_secs(1800)),
    ]
}

/// Xếp lượt huỷ cho đơn hết hạn lúc `at`. Các đơn hết hạn trong cùng một phút dùng chung một job.
pub(crate) async fn plan_expiry<D: Executor>(
    jobs: &JobQueue,
    transaction: &D,
    tenant: &TenantContext,
    at: Option<Timestamp>,
) -> Result<(), Error> {
    let Some(at) = at else { return Ok(()) };
    let minute = at.as_unix_seconds().div_euclid(MINUTE).saturating_add(1);
    let Some(run_at) = minute.checked_mul(MINUTE).and_then(Timestamp::from_unix_seconds) else {
        return Ok(());
    };
    let options = EnqueueOptions::default()
        .run_at(run_at)
        .unique_while_pending(format!("{}:{minute}", ExpireDue::KIND));
    jobs.enqueue(transaction, tenant, &ExpireDue {}, options).await.map(drop)
}

impl OrderService {
    /// Huỷ các đơn đã quá hạn, mỗi đơn một transaction. Một đơn lỗi không chặn các đơn sau.
    pub(crate) async fn expire_due(&self, tenant: &TenantContext) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Order>();
            let find = find
                .filter(Order::EXPIRES_AT.is_not_null())
                .filter(Order::EXPIRES_AT.lte(Some(Timestamp::now())))
                .filter(Order::STATUS.ne(status::PLACING.to_owned()))
                .filter(Order::ID.gt(after));
            let due = find.order_asc(Order::ID).limit(BATCH).all().await?;
            let Some(last) = due.last() else { return Ok(()) };
            after = last.id;
            for order in due {
                if let Err(error) = self.expire(tenant, order.id).await {
                    tracing::error!(code = error.code(), order = %order.id, "an order did not expire");
                }
            }
        }
    }

    async fn plan_next_expiry(&self, tenant: &TenantContext) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Order>();
        let find = find
            .filter(Order::EXPIRES_AT.is_not_null())
            .filter(Order::STATUS.ne(status::PLACING.to_owned()));
        let Some(next) = find.order_asc(Order::EXPIRES_AT).one().await? else { return Ok(()) };
        let transaction = tenant.db().begin_write().await?;
        let at = next.expires_at.map(|at| at.max(Timestamp::now()));
        plan_expiry(&self.jobs, &transaction, tenant, at).await?;
        transaction.commit().await
    }

    /// Làm tiếp mọi việc còn dở của khách.
    pub(crate) async fn reconcile(&self, tenant: &TenantContext) -> Result<(), Error> {
        let who = &Who::system();
        let read = tenant.db().read_latest();
        let now = Timestamp::now();
        // Trạng thái `placing` không bao giờ nhiều: mỗi lần đặt chỉ ở đó vài giây.
        // Đi hết bằng con trỏ ID: việc không bao giờ xong được (kho đã tách sang khách khác) không được đứng chắn việc của đơn sau.
        let mut after = Uuid::nil();
        loop {
            let find = read.find::<Order>().filter(Order::STATUS.eq(status::PLACING.to_owned()));
            let find = find.filter(Order::CREATED_AT.lte(now - ABANDONED));
            let rows = find.filter(Order::ID.gt(after)).order_asc(Order::ID).limit(BATCH);
            let rows = rows.all().await?;
            let Some(last) = rows.last() else { break };
            after = last.id;
            for order in rows {
                later(self.abandon(tenant, who, &order).await, order.id);
            }
        }
        after = Uuid::nil();
        loop {
            let find = read.find::<Order>().filter(Order::STATUS.ne(status::PLACING.to_owned()));
            let find = find.filter(Order::STOCK.is_in(unfinished()));
            let find = find.filter(Order::STOCK_AT.lte(now - STUCK));
            let rows = find.filter(Order::ID.gt(after)).order_asc(Order::ID).limit(BATCH);
            let rows = rows.all().await?;
            let Some(last) = rows.last() else { break };
            after = last.id;
            for order in rows {
                later(self.settle_stock(tenant, who, order.id).await, order.id);
            }
        }
        after = Uuid::nil();
        loop {
            let find = read.find::<Return>().filter(Return::STOCK.is_in(unfinished()));
            let find = find.filter(Return::STOCK_AT.lte(now - STUCK));
            let rows = find.filter(Return::ID.gt(after)).order_asc(Return::ID).limit(BATCH);
            let rows = rows.all().await?;
            let Some(last) = rows.last() else { break };
            after = last.id;
            for back in rows {
                later(self.restock(tenant, who, back.id).await, back.id);
            }
        }
        self.ask_about_refunds(tenant).await
    }

    /// Gia hạn lần giữ của các đơn không có hạn, trước khi kho tự nhả ([`RENEW`]). Lần giữ đã mất, hay kho đã sang khách khác, thì đơn thành thiếu hàng và cửa hàng được báo.
    async fn renew_holds(&self, tenant: &TenantContext) -> Result<(), Error> {
        let (who, mut after) = (&Who::system(), Uuid::nil());
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Order>().filter(Order::STOCK.eq(stock::HELD.to_owned()));
            let find = find.filter(Order::EXPIRES_AT.is_null());
            let find = find.filter(Order::STOCK_AT.lte(Timestamp::now() - RENEW));
            let rows = find.filter(Order::ID.gt(after)).order_asc(Order::ID).limit(BATCH);
            let rows = rows.all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            for order in rows {
                if self.stock_moved(tenant, &order, stock::TO_KEEP, order.hold_attempt).await? {
                    later(self.settle_stock(tenant, who, order.id).await, order.id);
                }
            }
        }
    }

    /// Hai khách vừa gộp: phần của một lần giữ cũ ở kho bên kia vừa về, có thể còn giữ hay đã trừ dở. Đơn đã giao hay đã huỷ thì không còn lệnh nào nhìn tới nó, nên nhả ở đây, cho mọi đơn.
    async fn old_holds(&self, tenant: &TenantContext) -> Result<(), Error> {
        let (who, mut after) = (&Who::system(), Uuid::nil());
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Order>().filter(Order::HOLD_ATTEMPT.gt(1));
            let rows = find.filter(Order::ID.gt(after)).order_asc(Order::ID).limit(BATCH);
            let rows = rows.all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            for order in &rows {
                self.let_go_old(tenant, who, order).await;
            }
        }
    }

    /// Đơn vừa sang từ khách khác: kho giữ hàng cho nó có sang cùng không thì phải hỏi; đơn đang thiếu thì kho vừa gộp về có thể có hàng. Chỉ đánh dấu; job đối soát hỏi từng đơn.
    async fn check_holds(&self, tenant: &TenantContext) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Order>();
            let update = update
                .set(Order::STOCK, stock::TO_KEEP.to_owned())
                .set(Order::STOCK_AT, Timestamp::now());
            update.filter(Order::STOCK.eq(stock::HELD.to_owned())).exec().await?;
            let open = [status::PENDING, status::CONFIRMED, status::PREPARING].map(str::to_owned);
            let update = transaction.update::<Order>();
            let update = update
                .set(Order::STOCK, stock::TO_HOLD.to_owned())
                .set(Order::STOCK_AT, Timestamp::now());
            let update = update.filter(Order::STOCK.eq(stock::SHORT.to_owned()));
            update.filter(Order::STATUS.is_in(open)).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Đóng các đơn đã giao, đã trả đủ, đã hết hạn trả hàng.
    async fn complete_old(&self, tenant: &TenantContext) -> Result<(), Error> {
        let who = &Who::system();
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Order>();
            let find = find
                .filter(Order::STATUS.eq(status::DELIVERED.to_owned()))
                .filter(Order::ID.gt(after));
            let rows = find.order_asc(Order::ID).limit(BATCH).all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            for order in rows {
                let Some(delivered) = order.delivery_recorded_at else { continue };
                let shop = settings::shop(&read, tenant, order.org_id).await?;
                let days =
                    shop.return_days.max(order.return_days).max(law::termination_days(delivered));
                if delivered + Duration::from_days(days.into()) > Timestamp::now() {
                    continue;
                }
                // Còn nợ tiền hay còn yêu cầu trả hàng thì để cửa hàng xử lý.
                match self.complete(tenant, who, Right::System, order.id).await {
                    Err(error)
                        if !matches!(
                            error.code(),
                            "orders.not_paid" | "orders.return_open" | "orders.refund_due"
                        ) =>
                    {
                        return Err(error);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn unfinished() -> Vec<String> {
    let all =
        [stock::TO_HOLD, stock::TO_KEEP, stock::TO_RELEASE, stock::TO_COMMIT, stock::TO_TAKE_BACK];
    all.map(str::to_owned).to_vec()
}

/// Một việc hỏng không chặn việc của đơn khác: ghi log, lượt sau làm lại.
fn later(result: Result<(), Error>, id: Uuid) {
    if let Err(error) = result {
        tracing::warn!(code = error.code(), %id, "unfinished work of an order is tried again later");
    }
}

pub(crate) struct Expire(pub(crate) Arc<OrderService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Expire {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        self.0.expire_due(tenant).await?;
        self.0.plan_next_expiry(tenant).await
    }
}

/// Khách vừa nhận dữ liệu của khách khác (tách, gộp): job chờ không sang cùng, nên xếp lại; kho có thể đã ở lại, nên hỏi lại.
#[autoxide_kernel::async_trait]
impl EventHandler for Expire {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.0.plan_next_expiry(&event.tenant).await?;
        // Đơn đang chờ hàng trước: lượt dọn sau có thể dài ở khách rất lớn.
        self.0.check_holds(&event.tenant).await?;
        self.0.old_holds(&event.tenant).await
    }
}

pub(crate) struct Reconcile(pub(crate) Arc<OrderService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Reconcile {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        self.0.reconcile(tenant).await
    }
}

pub(crate) struct StartDay(pub(crate) Arc<OrderService>);

#[autoxide_kernel::async_trait]
impl JobHandler for StartDay {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        self.0.expire_due(tenant).await?;
        self.0.forget_old_carts(tenant).await?;
        self.0.renew_holds(tenant).await?;
        self.0.complete_old(tenant).await?;
        crate::people::forget_due(tenant).await
    }
}
