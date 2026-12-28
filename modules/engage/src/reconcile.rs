//! Đối chiếu với `content` và với các lượt tách / gộp khách sau khi module lỡ event (bị tắt, gói của khách không có nó hay đang chỉ đọc): core gọi job này một lần cho khách đó khi
//! module chạy lại (`Manifest::after_missed_events`).
//!
//! Bình luận giữ bản sao trạng thái của module khác: bài bị xoá thì hẹn xoá bình luận, bài đổi nút thì luồng đi theo. Bản tin có việc phải làm một lần khi
//! dữ liệu vừa sang khách khác (`newsletter/homes.rs`). Phần còn lại không cần: lời từ chối ở `privacy` được hỏi lại trước mỗi thư, địa chỉ bị trả lại
//! thì lần gửi sau lại bị trả.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::comments::entity::Thread;
use crate::comments::service::Comments;
use crate::newsletter::Arrived;

pub(crate) const KIND: &str = "engage.reconcile";

/// Số luồng mỗi job; hết thì xếp job nối tiếp.
// Test chạy với lô nhỏ, để phần nối tiếp được chạy thật.
const BATCH: u64 = if cfg!(test) { 2 } else { 500 };

/// Làm tiếp từ sau luồng `after`. Job đầu do core xếp, không mang gì.
#[derive(Debug, Serialize, Deserialize)]
struct Continue {
    after: Uuid,
}

impl Job for Continue {
    const KIND: &'static str = KIND;
}

struct Reconcile {
    comments: Arc<Comments>,
    arrived: Arc<Arrived>,
    jobs: JobQueue,
}

pub(crate) fn start(
    context: &mut StartContext<'_>,
    comments: Arc<Comments>,
    arrived: Arc<Arrived>,
) -> Result<(), Error> {
    let reconcile = Reconcile { comments, arrived, jobs: context.kernel()? };
    context.job(JobRegistration::new(KIND, Arc::new(reconcile)))
}

#[autoxide_kernel::async_trait]
impl JobHandler for Reconcile {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let after = match &job.payload {
            payload if payload.is_null() => {
                self.arrived.catch_up(tenant).await?;
                Uuid::nil()
            }
            payload => {
                let next: Continue =
                    serde_json::from_value(payload.clone()).map_err(Error::internal)?;
                next.after
            }
        };
        self.follow_posts(tenant, after).await
    }
}

impl Reconcile {
    async fn follow_posts(&self, tenant: &TenantContext, after: Uuid) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Thread>().filter(Thread::ENTRY_DELETED.eq(false));
        let find = find.filter(Thread::ID.gt(after)).order_asc(Thread::ID).limit(BATCH);
        let threads: Vec<(Uuid, Uuid)> = find.select((Thread::ID, Thread::ENTRY_ID)).all().await?;
        for (_, entry) in &threads {
            self.comments.follow(tenant, *entry).await?;
        }
        let Some((last, _)) = threads.last().filter(|_| threads.len() as u64 == BATCH) else {
            return Ok(());
        };
        let transaction = tenant.db().begin_write().await?;
        self.jobs
            .enqueue(&transaction, tenant, &Continue { after: *last }, EnqueueOptions::default())
            .await?;
        transaction.commit().await
    }
}
