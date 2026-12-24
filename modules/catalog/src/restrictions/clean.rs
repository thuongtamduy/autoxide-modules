//! Job dọn hằng ngày: xoá lệnh ẩn đã gỡ quá hạn luật bắt giữ (`content::api::restrictions_kept_since`), kèm nguyên văn trong đó. Lệnh chưa gỡ
//! không bao giờ bị dọn. Chạy lại vô hại.

use std::time::Duration;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::CrossTenant;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::{Restriction, RestrictionContent};
use super::service::holders_in_evidence;
use crate::versions::clean::forget_holders;

pub(crate) const CLEAN: &str = "catalog.clean_restrictions";

pub(crate) const SWEEP: CrossTenant = CrossTenant::new(
    "catalog.clean_restrictions",
    "Delete the records of legal restrictions of products and categories past their retention period, of every tenant.",
);

/// Số dòng mỗi transaction: mỗi dòng có thể mang nguyên văn dài.
const BATCH: u64 = 200;

pub(crate) fn schedule() -> Schedule {
    Schedule::new(CLEAN, CLEAN, Duration::from_secs(24 * 3_600))
}

pub(crate) struct Clean;

#[autoxide_kernel::async_trait]
impl JobHandler for Clean {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let expired = content::api::restrictions_kept_since(Timestamp::now())?;
        let everyone = job.sweep_all_tenants(&SWEEP)?;
        loop {
            let transaction = everyone.begin_write().await?;
            let find = transaction.find::<Restriction>();
            let find = find.filter(Restriction::LIFTED_AT.lt(Some(expired)));
            let find = find.order_asc(Restriction::LIFTED_AT).limit(BATCH);
            let old = find.select((Restriction::ID,)).all().await?;
            if old.is_empty() {
                return Ok(());
            }
            // Hai khách cùng giữ một ID (danh mục dùng chung, sau khi tách) thì mỗi bên một `lifted_at`: xét lại hạn khi xoá.
            let ids: Vec<Uuid> = old.into_iter().map(|(id,)| id).collect();
            let evidence = transaction.find::<RestrictionContent>();
            let evidence = evidence.filter(RestrictionContent::ID.is_in(ids.iter().copied()));
            let evidence = evidence.all().await?.into_iter().filter_map(|row| row.content);
            let named = evidence.flat_map(|json| holders_in_evidence(&json)).collect();
            let delete = transaction.delete::<Restriction>().filter(Restriction::ID.is_in(ids));
            delete.filter(Restriction::LIFTED_AT.lt(Some(expired))).exec().await?;
            // Tên người đứng tên giấy tờ mà chỉ chứng cứ vừa xoá còn trỏ tới.
            forget_holders(&transaction, named).await?;
            transaction.commit().await?;
        }
    }
}
