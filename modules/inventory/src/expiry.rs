//! Nhả các lần giữ hết hạn, đúng lúc: lệnh giữ xếp một job cho phút mà nó hết hạn, và mỗi lượt chạy tự xếp lượt cho lần hết hạn kế tiếp. Lượt kiểm
//! đầu ngày (`daily.rs`) cũng nhả, phòng khi một job đã mất.

use std::sync::Arc;

use autoxide_kernel::db::{Executor, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::entity::{Reservation, hold_status};
use crate::replay;
use crate::service::InventoryService;

const MINUTE: i64 = 60;
const RETRY: i64 = 15 * MINUTE;

/// Nhả mọi lần giữ của khách đã quá hạn lúc job chạy.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct LetGoDue {}

impl Job for LetGoDue {
    const KIND: &'static str = "inventory.let_go_due";
}

/// Xếp lượt nhả cho lần giữ hết hạn lúc `at`. Các lần hết hạn trong cùng một phút dùng chung một job.
pub(crate) async fn plan<D: Executor>(
    jobs: &JobQueue,
    transaction: &D,
    tenant: &TenantContext,
    at: Option<Timestamp>,
) -> Result<(), Error> {
    let Some(at) = at else { return Ok(()) };
    let minute = at.as_unix_seconds().div_euclid(MINUTE).saturating_add(1);
    // Hạn quá xa thì không xếp được giờ: lượt đầu ngày sẽ nhả.
    let Some(run_at) = minute.checked_mul(MINUTE).and_then(Timestamp::from_unix_seconds) else {
        return Ok(());
    };
    let options = EnqueueOptions::default()
        .run_at(run_at)
        .unique_while_pending(format!("{}:{minute}", LetGoDue::KIND));
    jobs.enqueue(transaction, tenant, &LetGoDue {}, options).await.map(drop)
}

/// Lúc thử lại các lần vừa lỗi: mốc 15 phút của đồng hồ, để mọi lượt chạy trong khoảng đó xếp cùng MỘT job thay vì mỗi lượt đẻ một chuỗi riêng.
fn next_try() -> Option<Timestamp> {
    let now = Timestamp::now().as_unix_seconds();
    Timestamp::from_unix_seconds((now.div_euclid(RETRY) + 1) * RETRY)
}

/// Xếp lượt nhả cho lần giữ hết hạn sớm nhất sau `after`, và không muộn hơn `latest`.
async fn plan_next(
    jobs: &JobQueue,
    tenant: &TenantContext,
    after: Option<Timestamp>,
    latest: Option<Timestamp>,
) -> Result<(), Error> {
    let read = tenant.db().read_latest();
    let find = read.find::<Reservation>();
    let mut find = find
        .filter(Reservation::STATUS.eq(hold_status::HELD.to_owned()))
        .filter(Reservation::EXPIRES_AT.is_not_null());
    if let Some(after) = after {
        find = find.filter(Reservation::EXPIRES_AT.gt(Some(after)));
    }
    let next = find.order_asc(Reservation::EXPIRES_AT).one().await?;
    // Đã quá hạn từ lúc vừa quét xong: phút kế tiếp.
    let next = next.and_then(|next| next.expires_at).map(|at| at.max(Timestamp::now()));
    let Some(at) = next.into_iter().chain(latest).min() else { return Ok(()) };
    let transaction = tenant.db().begin_write().await?;
    plan(jobs, &transaction, tenant, Some(at)).await?;
    transaction.commit().await
}

pub(crate) struct LetGo(pub(crate) Arc<InventoryService>);

#[autoxide_kernel::async_trait]
impl JobHandler for LetGo {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let started = Timestamp::now();
        let failed = self.0.release_due(tenant).await?;
        // Lần vừa lỗi thì thử lại sau, không phải ngay phút kế tiếp: lỗi có thể còn đó mãi.
        let again = if failed > 0 { next_try() } else { None };
        plan_next(&self.0.jobs, tenant, Some(started), again).await
    }
}

/// Khách vừa nhận dữ liệu của khách khác (tách, gộp): lần giữ có dòng ở cả hai bên thì tính lại tóm tắt; job chờ không sang cùng, nên xếp lại.
#[autoxide_kernel::async_trait]
impl EventHandler for LetGo {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Đối soát hỏng cũng không được làm mất lượt nhả.
        let checked = self.0.check_holds(&event.tenant).await;
        // Kho và hàng vừa sang: bên nghe event ở khách này có thể chưa từng nghe về chúng.
        let again = async {
            let transaction = event.tenant.db().begin_write().await?;
            replay::queue(&self.0.jobs, &transaction, &event.tenant).await?;
            transaction.commit().await
        };
        let again = again.await;
        plan_next(&self.0.jobs, &event.tenant, None, None).await.and(checked).and(again)
    }
}
