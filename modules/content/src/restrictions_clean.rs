//! Job dọn hằng ngày: xoá lệnh ẩn đã gỡ quá hạn luật bắt giữ (`api/takedown_law.rs`), kèm nguyên văn trong đó. Lệnh chưa
//! gỡ không bao giờ bị dọn. Chạy lại vô hại.

use std::time::Duration;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::CrossTenant;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::restrictions_kept_since;
use crate::restrictions::Restriction;

pub(crate) const CLEAN: &str = "content.clean_restrictions";

/// Lý do job rời bộ lọc khách: kernel chỉ nhận lý do khai trong manifest.
pub(crate) const SWEEP: CrossTenant = CrossTenant::new(
    "content.clean_restrictions",
    "Delete the records of legal restrictions past their retention period, of every tenant.",
);

/// Số dòng mỗi transaction: mỗi dòng có thể mang nguyên văn hơn 512 KiB.
const BATCH: u64 = 200;

pub(crate) fn schedule() -> Schedule {
    Schedule::new(CLEAN, CLEAN, Duration::from_secs(24 * 3_600))
}

pub(crate) struct Clean;

#[autoxide_kernel::async_trait]
impl JobHandler for Clean {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let expired = restrictions_kept_since(Timestamp::now())?;
        let everyone = job.sweep_all_tenants(&SWEEP)?;
        loop {
            let transaction = everyone.begin_write().await?;
            let old: Vec<(Uuid,)> = transaction
                .find::<Restriction>()
                .filter(Restriction::LIFTED_AT.lt(Some(expired)))
                .order_asc(Restriction::LIFTED_AT)
                .limit(BATCH)
                .select((Restriction::ID,))
                .all()
                .await?;
            if old.is_empty() {
                return Ok(());
            }
            let ids: Vec<Uuid> = old.into_iter().map(|(id,)| id).collect();
            transaction.delete::<Restriction>().filter(Restriction::ID.is_in(ids)).exec().await?;
            transaction.commit().await?;
        }
    }
}
