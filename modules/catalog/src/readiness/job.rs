//! Lịch và job của lượt kiểm đầu ngày.
//!
//! - [`StartDay`]: lịch của core xếp cho mỗi khách một job đầu mỗi giờ, nên có lượt đúng 0 giờ Việt Nam; máy chủ nghỉ qua giờ đó thì chạy bù lúc
//!   khởi động. Nó xếp [`CheckSales`] của ngày hôm đó, khoá duy nhất theo ngày nên các giờ sau không sinh job thừa. Mỗi giờ chứ không mỗi ngày: core
//!   bỏ hẳn lượt của khách đang tạm khoá hay gói đang không có module, mà mở lại giữa ngày thì phải xét ngay, không chờ hôm sau.
//! - [`Check`] xét tối đa [`ROUNDS`] lô rồi xếp job nối tiếp từ chỗ đang dở. Có hàng xét lỗi thì job báo lỗi để được chạy lại; phần nối
//!   tiếp vẫn đi, không chờ.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration, Schedule,
};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::notice::Notices;
use crate::entity::Product;
use crate::products::ProductService;
use crate::rules::applied::today;
use crate::rules::pack;
use crate::versions;

pub(crate) const START_DAY: &str = "catalog.start_sale_checks";
/// Tên lịch mang phiên bản gói luật (có test giữ hai bên khớp nhau): lịch tên mới thì core chạy ngay lượt của hôm nay, nên cài gói luật mới giữa
/// ngày thì hàng đang bán được xét theo gói đó ngay, không chờ giờ kế.
const SCHEDULE: &str = "catalog.sale_checks_2026_12_24_4";
const EVERY: std::time::Duration = std::time::Duration::from_secs(3600);
/// Số hàng mỗi lô, số lô mỗi lượt chạy.
// Test chạy với lô nhỏ, để phần nối tiếp được chạy thật chứ không phải tạo hàng nghìn sản phẩm.
const BATCH: u64 = if cfg!(test) { 2 } else { 50 };
const ROUNDS: usize = if cfg!(test) { 2 } else { 40 };

pub(crate) fn schedule() -> Schedule {
    Schedule::new(SCHEDULE, START_DAY, EVERY).for_each_tenant()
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

pub(crate) fn start_day(jobs: JobQueue) -> JobRegistration {
    // Cả khi gói dịch vụ của khách đang chỉ đọc, như lượt kiểm mà nó xếp.
    JobRegistration::new(START_DAY, Arc::new(StartDay { jobs })).allowed_while_read_only()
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

/// Xếp lượt kiểm hôm nay của `tenant`, nếu khách từng bán gì. Đã xếp thì không làm gì.
pub(crate) async fn plan(jobs: &JobQueue, tenant: &TenantContext) -> Result<(), Error> {
    // Từng bán, không phải đang bán: hàng đã ngừng còn trang và ảnh, mà ngày cấm trưng bày thì phải đóng ảnh (`rules/display.rs`).
    let sold = Product::FIRST_ACTIVE_AT.is_not_null();
    if !tenant.db().read_latest().find::<Product>().filter(sold).exists().await? {
        return Ok(());
    }
    // Kèm phiên bản gói luật: nâng cấp giữa ngày thì xét lại theo gói mới, dù hôm nay đã xét theo gói cũ.
    let run = format!("{}:{}", today(), pack::law()?.version);
    let options = EnqueueOptions::default().unique_key(format!("sales:{run}"));
    let kept = format!("versions:{run}");
    let transaction = tenant.db().begin_write().await?;
    let job = CheckSales { run, after: Uuid::nil() };
    jobs.enqueue(&transaction, tenant, &job, options).await?;
    // Quy tắc tới ngày hiệu lực thì câu cảnh báo, nội dung nhãn trên trang đổi từ 0 giờ mà không ai sửa gì.
    versions::job::enqueue_all_at(&transaction, tenant, Timestamp::now(), kept).await?;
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

struct StartDay {
    jobs: JobQueue,
}

#[autoxide_kernel::async_trait]
impl JobHandler for StartDay {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref();
        let tenant = tenant.ok_or_else(|| Error::internal("a day starts for one tenant"))?;
        plan(&self.jobs, tenant).await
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Đổi `version` của gói luật thì phải đổi [`SCHEDULE`], không thì gói mới phải chờ tới giờ kế mới được xét.
    #[test]
    fn ten_lich_theo_phien_ban_goi_luat() {
        let version = pack::law().unwrap().version.replace(['-', '.'], "_");
        assert_eq!(SCHEDULE, format!("catalog.sale_checks_{version}"));
    }
}
