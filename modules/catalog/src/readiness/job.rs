//! Lịch và job của lượt kiểm đầu ngày.
//!
//! - [`Sweep`] chạy mỗi giờ trên từng database: xếp cho mỗi khách từng có hàng bán MỘT job cho hôm nay và một job cho đúng 0 giờ ngày
//!   mai (giờ Việt Nam). Khoá duy nhất theo ngày nên xếp lại không sinh job thừa; máy chủ nghỉ qua nửa đêm thì lượt quét đầu tiên xếp
//!   bù ngay.
//! - [`Check`] xét tối đa [`ROUNDS`] lô rồi xếp job nối tiếp từ chỗ đang dở. Có hàng xét lỗi thì job báo lỗi để được chạy lại; phần nối
//!   tiếp vẫn đi, không chờ.
//!
//! Lịch của core chỉ chạy theo cả database, nên phải mở từng khách bằng `TenantDirectory` (hạng thử nghiệm): `docs/DECISIONS.md`.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration, Schedule,
};
use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::{Date, TimeZone, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::notice::Notices;
use crate::entity::Product;
use crate::products::ProductService;
use crate::rules::applied::today;
use crate::rules::pack;
use crate::versions;

pub(crate) const SWEEP_KIND: &str = "catalog.plan_sale_checks";
/// Số hàng mỗi lô, số lô mỗi lượt chạy.
// Test chạy với lô nhỏ, để phần nối tiếp được chạy thật chứ không phải tạo hàng nghìn sản phẩm.
const BATCH: u64 = if cfg!(test) { 2 } else { 50 };
const ROUNDS: usize = if cfg!(test) { 2 } else { 40 };

pub(crate) const SWEEP: CrossTenant = CrossTenant::new(
    "catalog.plan_sale_checks",
    "Every day, queue in each tenant that ever had a product on sale the check that stops selling and showing what no \
     longer may be. It reads which tenants have such products, nothing else of them.",
);

pub(crate) fn schedule() -> Schedule {
    Schedule::new(SWEEP_KIND, SWEEP_KIND, std::time::Duration::from_secs(3_600))
}

/// Xét hàng đang bán của một khách, từ sau ID `after`.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CheckSales {
    /// Lượt nào: ngày, hay `now-…` khi quy tắc vừa đổi. Chỉ để đặt khoá của phần nối tiếp.
    run: String,
    after: Uuid,
}

impl Job for CheckSales {
    const KIND: &'static str = "catalog.check_sales";
}

pub(crate) fn sweep(jobs: JobQueue, tenants: TenantDirectory) -> JobRegistration {
    JobRegistration::new(SWEEP_KIND, Arc::new(Sweep { jobs, tenants }))
}

/// Lượt quét, để test chạy thẳng: lịch của core không chạy theo đồng hồ của test.
#[cfg(test)]
pub(super) fn sweep_handler(jobs: JobQueue, tenants: TenantDirectory) -> impl JobHandler {
    Sweep { jobs, tenants }
}

pub(crate) fn check(
    products: Arc<ProductService>,
    jobs: JobQueue,
    notices: Notices,
) -> JobRegistration {
    // Cả khi gói dịch vụ của khách đang chỉ đọc: luật cấm bán không chờ khách trả tiền.
    JobRegistration::new(CheckSales::KIND, Arc::new(Check { products, jobs, notices }))
        .allowed_while_read_only()
}

/// Xếp lượt kiểm cho ngày `day` của `tenant`. Đã xếp thì không làm gì.
async fn plan(jobs: &JobQueue, tenant: &TenantContext, day: Date) -> Result<(), Error> {
    let start = TimeZone::fixed(7 * 3600).and_then(|zone| day.start_of_day_in(&zone));
    // Kèm phiên bản gói luật: nâng cấp giữa ngày thì gói mới được xét ngay ở lượt quét tới, dù hôm nay đã xét theo gói cũ.
    let run = format!("{day}:{}", pack::law()?.version);
    let options = EnqueueOptions::default()
        .run_at(start.unwrap_or_else(|| day.start_of_day_utc()))
        .unique_key(format!("sales:{run}"));
    let kept = format!("versions:{run}");
    let transaction = tenant.db().begin_write().await?;
    let job = CheckSales { run, after: Uuid::nil() };
    jobs.enqueue(&transaction, tenant, &job, options).await?;
    // Quy tắc tới ngày hiệu lực thì câu cảnh báo, nội dung nhãn trên trang đổi từ 0 giờ mà không ai sửa gì.
    let start = start.unwrap_or_else(|| day.start_of_day_utc()).max(Timestamp::now());
    versions::job::enqueue_all_at(&transaction, tenant, start, kept).await?;
    transaction.commit().await
}

/// Quy tắc, nhóm hàng hay giấy tờ vừa đổi trong `transaction`: xét lại hàng đang bán ngay trong phút tới, không chờ ngày mai. Nhiều
/// thay đổi trong cùng một phút chung một lượt.
pub(crate) async fn recheck_soon(
    jobs: &JobQueue,
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: &TenantContext,
) -> Result<(), Error> {
    const MINUTE: i64 = 60;
    // Hai phút sau đầu phút này: transaction vừa đổi quy tắc chắc đã xong.
    let slot = Timestamp::now().as_unix_seconds() / MINUTE + 2;
    let at = Timestamp::from_unix_seconds(slot * MINUTE).unwrap_or_else(Timestamp::now);
    let run = format!("now-{slot}");
    let options = EnqueueOptions::default().run_at(at).unique_key(format!("sales:{run}"));
    let job = CheckSales { run, after: Uuid::nil() };
    jobs.enqueue(transaction, tenant, &job, options).await?;
    // Trang công khai theo quy tắc, nhóm, giấy tờ mới ngay từ bây giờ.
    versions::job::enqueue(transaction, tenant, versions::job::Which::All).await
}

struct Sweep {
    jobs: JobQueue,
    tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Sweep {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let everyone = job.sweep_all_tenants(&SWEEP)?;
        let read = everyone.read_latest();
        let today = today();
        let mut last = TenantKey::new(TenantId::from_uuid(Uuid::nil()));
        let (mut planned, mut failed) = (0, 0);
        loop {
            // Từng bán, không phải đang bán: hàng đã ngừng còn trang và ảnh, mà ngày cấm trưng bày thì phải đóng ảnh (`rules/display.rs`).
            let sold = Product::FIRST_ACTIVE_AT.is_not_null();
            let find = read.find::<Product>().filter(sold).filter(Product::TENANT_ID.gt(last));
            let find = find.order_asc(Product::TENANT_ID).limit(1);
            let Some((key,)) = find.select((Product::TENANT_ID,)).all().await?.pop() else { break };
            last = key;
            let id = TenantId::from_uuid(key.as_uuid());
            let queued = async {
                let tenant = self.tenants.open_other_tenant(id, &SWEEP).await?;
                plan(&self.jobs, &tenant, today).await?;
                match today.succ() {
                    Some(tomorrow) => plan(&self.jobs, &tenant, tomorrow).await,
                    None => Ok(()),
                }
            };
            // Một khách đang chuyển chỗ hay bị khoá không cản các khách sau; giờ sau quét lại.
            match queued.await {
                Ok(()) => planned += 1,
                Err(error) => {
                    failed += 1;
                    tracing::warn!(tenant_id = %id.as_uuid(), %error, "planning the check of products on sale failed; it is tried again in an hour");
                }
            }
        }
        tracing::info!(planned, failed, "checks of products on sale planned");
        Ok(())
    }
}

struct Check {
    products: Arc<ProductService>,
    jobs: JobQueue,
    notices: Notices,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Check {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let CheckSales { run, mut after } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("the check of products on sale needs its tenant"))?;
        // Lượt đầu của ngày, và mỗi lần quy tắc đổi: ảnh của thứ luật cấm trưng bày. Lỗi thì vẫn xét hàng đang bán đã, rồi mới báo.
        let closed = match after.is_nil() {
            true => self.products.close_undisplayed(tenant).await,
            false => Ok(()),
        };
        let (mut stopped, mut failed, mut finished) = (0, 0, false);
        for _ in 0..ROUNDS {
            let checked = self.products.check_on_sale(tenant, after, BATCH).await?;
            stopped += checked.stopped;
            failed += checked.failed;
            let Some(last) = checked.last else {
                finished = true;
                break;
            };
            after = last;
        }
        if !finished {
            // Khoá theo lượt và chỗ dở: job này chạy lại sau sự cố thì không sinh hai phần nối tiếp.
            let key = format!("sales:{run}:{after}");
            let options = EnqueueOptions::default().unique_key(key);
            let transaction = tenant.db().begin_write().await?;
            let rest = CheckSales { run: run.clone(), after };
            self.jobs.enqueue(&transaction, tenant, &rest, options).await?;
            transaction.commit().await?;
        }
        if stopped > 0 {
            tracing::info!(stopped, run, "products taken off sale: they no longer meet the rules");
        }
        // Báo một lần cho cả lượt, ở phần cuối. Phần giữa chạy lại sau sự cố thì phần cuối có thể đã báo xong: tự báo nốt hàng nó vừa xét.
        if finished || job.attempt > 1 {
            self.notices.announce(tenant).await?;
        }
        if failed > 0 {
            return Err(Error::internal(format!("{failed} products on sale could not be checked")));
        }
        closed
    }
}
