//! Job ghi sổ lúc một giá bắt đầu hay kết thúc. Nó KHÔNG quyết giá: người mua trả đúng giá theo giờ dù job trễ hay chưa chạy. Nó ghi lịch
//! sử, phát event, chốt giá gạch, và chép giá hẹn giờ của nút sản phẩm vào giá niêm yết.
//!
//! Một job của khách ghi MỌI giá đã tới giờ của khách đó, rồi tự xếp lần sau, nên job lỡ một lượt thì lượt sau làm bù; chạy hai lần hay hai
//! job cùng lúc thì lần sau không còn gì để ghi (`Ledger::settle` đọc sau khi khoá sản phẩm). Mỗi mốc giờ xếp hai job: đúng giờ, và dự
//! phòng.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::db::Executor;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde::Serialize;

use super::changes::PriceService;

const SPARE_AFTER: Duration = Duration::from_mins(15);
/// Sản phẩm không ghi sổ được thì thử lại vào mỗi mốc này trong ngày, cả khi các lượt thử lại của core đã hết: khách vừa tách chỉ có một chuỗi job tự
/// nối tiếp, đứt là các lần đổi giá sau cũng không vào sổ. Mốc chung nên bao nhiêu lượt chạy cũng chỉ xếp một job cho mỗi mốc.
const TRY_AGAIN_EVERY: Duration = Duration::from_hours(6);
/// Số giá đọc mỗi vòng, số vòng mỗi lượt chạy: còn sót thì xếp job chạy tiếp.
const BATCH: u64 = 200;
const ROUNDS: usize = 50;

#[derive(Serialize)]
pub(crate) struct BookPrices {}

impl Job for BookPrices {
    const KIND: &'static str = "catalog.book_prices";
}

/// Xếp job ghi sổ vào các lúc `times`, cùng transaction với thay đổi. Nhiều giá cùng giờ chung một job.
pub(super) async fn enqueue<C: Executor>(
    jobs: &JobQueue,
    transaction: &C,
    tenant: &TenantContext,
    times: impl IntoIterator<Item = Timestamp>,
) -> Result<(), Error> {
    for at in times {
        let key = format!("prices:{}", at.as_unix_micros());
        for (key, at) in [(key.clone(), at), (format!("{key}:spare"), at + SPARE_AFTER)] {
            let options = EnqueueOptions::default().run_at(at).unique_while_pending(key);
            jobs.enqueue(transaction, tenant, &BookPrices {}, options).await?;
        }
    }
    Ok(())
}

/// Ghi bù mọi giá đã tới giờ, rồi xếp tiếp các lần sau: cho khách có giá hẹn giờ mà không còn job nào chờ.
pub(crate) async fn resume<C: Executor>(
    jobs: &JobQueue,
    transaction: &C,
    tenant: &TenantContext,
) -> Result<(), Error> {
    enqueue(jobs, transaction, tenant, [Timestamp::now()]).await
}

pub(super) fn registration(service: Arc<PriceService>) -> JobRegistration {
    JobRegistration::new(BookPrices::KIND, Arc::new(Handler(service)))
}

struct Handler(Arc<PriceService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Handler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("the job that books prices belongs to one tenant"))?;
        let mut booked = 0;
        let mut failed = BTreeMap::new();
        for _ in 0..ROUNDS {
            let products = self.0.settle_due(tenant, BATCH, &mut failed).await?;
            if products == 0 {
                break;
            }
            booked += products;
        }
        if booked > 0 {
            tracing::info!(products = booked, "price changes booked");
        }
        let again = (!failed.is_empty()).then(|| next_try(Timestamp::now()));
        let next = self.0.next_due(tenant, &failed).await?;
        if let Some(next) = next.into_iter().chain(again).min() {
            let transaction = tenant.db().begin_write().await?;
            // Còn sót việc đã tới giờ: chạy tiếp ngay, với khoá khác khoá của job đang chạy.
            let next = next.max(Timestamp::now());
            enqueue(&self.0.jobs, &transaction, tenant, [next]).await?;
            transaction.commit().await?;
        }
        // Việc của mọi sản phẩm khác đã xong; báo lỗi để core chạy lại cho sản phẩm hỏng, và để người vận hành thấy.
        failed.into_values().next().map_or(Ok(()), Err)
    }
}

/// Mốc thử lại đầu tiên sau `now`, tính theo giờ UTC.
fn next_try(now: Timestamp) -> Timestamp {
    let every = TRY_AGAIN_EVERY.as_micros();
    let past = now.as_unix_micros().rem_euclid(every);
    now + Duration::from_micros(every - past)
}

/// Sau khi tách / gộp: job không đi theo dữ liệu, nên khách nhận xếp lại một job; nó ghi bù rồi tự xếp các lần sau.
pub(super) struct Requeue(pub Arc<PriceService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Requeue {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let transaction = event.tenant.db().begin_write().await?;
        resume(&self.0.jobs, &transaction, &event.tenant).await?;
        transaction.commit().await
    }
}
