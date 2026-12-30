//! Việc làm bù khi module từng bị tắt trên máy chủ (`AUTOXIDE_MODULES`) rồi bật lại (`Manifest::after_missed_events`). Core không giao lại event
//! nào của quãng đó và không nói đã lỡ những event nào, nên job tính lại mọi thứ ở đây suy ra từ cây tổ chức và từ giờ giấc. Việc nào cũng đọc
//! tình trạng lúc này và không đổi gì khi đã đúng. Bên nghe event mới của module khác mà tình trạng chép lại có thể lệch thì cũng phải thêm vào đây.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, JobQueue, JobRegistration};

use crate::price_plans::job as book;
use crate::readiness::job as sales;
use crate::search::refresh::{Refresher, Which};

pub(crate) const CATCH_UP: &str = "catalog.catch_up";

struct CatchUp {
    refresher: Refresher,
}

pub(crate) fn catch_up(refresher: Refresher) -> JobRegistration {
    JobRegistration::new(CATCH_UP, Arc::new(CatchUp { refresher }))
}

#[autoxide_kernel::async_trait]
impl JobHandler for CatchUp {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref();
        let tenant = tenant.ok_or_else(|| Error::internal("catching up belongs to one tenant"))?;
        let jobs = JobQueue::new("catalog");
        let transaction = tenant.db().begin_write().await?;
        // Nút đã dời thì hàng đang bán theo quy tắc của các nút trên mới; kèm bản đã đăng của mọi sản phẩm.
        sales::recheck_soon(&jobs, &transaction, tenant).await?;
        // Giá đã tới giờ trong lúc tắt thì vào sổ, rồi chuỗi job ghi sổ tự nối tiếp.
        book::resume(&jobs, &transaction, tenant).await?;
        // Khoá tìm và giá theo nút bán.
        self.refresher.enqueue(&transaction, tenant, Which::All).await?;
        transaction.commit().await
    }
}
