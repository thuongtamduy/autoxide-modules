//! Lượt xuất file, chạy nền bằng hàng đợi của core.
//!
//! - Tạo lượt ghi dòng `queued`, job và event cùng một transaction. Job dựng file rồi ghi mọi khúc và đổi sang `ready`
//!   trong MỘT transaction có điều kiện `status = 'queued'`: job chạy lại sau sự cố không tạo khúc trùng.
//! - Job kiểm lại người xuất lúc chạy (`PrincipalSnapshot::recheck`), và chỉ lấy thứ trong phạm vi đọc khi đó. Tải về
//!   kiểm lần nữa: còn `catalog.read` ở MỌI nút có dữ liệu trong file.
//! - Chỉ người tạo thấy lượt của mình. Giữ một ngày (job hẹn giờ xoá), mỗi người tối đa [`KEPT`] lượt.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::access::{
    ACTOR_REVOKED, CREDENTIAL_REVOKED, PERMISSION_REVOKED, Principal, PrincipalSnapshot, Recheck,
    Rights,
};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Event, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::{Export, ExportPart};
use super::files::{self, ExportFilter, ExportKind};
use crate::config::Shops;
use crate::permissions::CATALOG_READ;
use crate::scope;

/// Số lượt giữ lại của một người; tạo thêm thì xoá lượt cũ nhất.
pub(super) const KEPT: u64 = 5;
/// File giữ bao lâu.
const KEEP: Duration = Duration::from_hours(24);
const PART_BYTES: usize = 256 * 1024;
const ATTEMPTS: i32 = 5;

/// A CSV export was asked for.
#[derive(Debug, Serialize, Schema)]
pub(super) struct ExportRequested {
    pub export_id: Uuid,
    /// `products`, `categories` or `brands`.
    pub kind: String,
}

impl Event for ExportRequested {
    const NAME: &'static str = "catalog.export_requested";
}

pub(super) fn events() -> [EventInfo; 1] {
    [EventInfo::of::<ExportRequested>("A CSV export of the catalog was asked for.")]
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RunExport {
    export_id: Uuid,
    principal: PrincipalSnapshot,
}

impl Job for RunExport {
    const KIND: &'static str = "catalog.export";
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ExpireExport {
    export_id: Uuid,
}

impl Job for ExpireExport {
    const KIND: &'static str = "catalog.expire_export";
}

pub(super) struct ExportService {
    outbox: Outbox,
    jobs: JobQueue,
    shops: Shops,
    recheck: Recheck,
}

impl ExportService {
    pub(super) fn new(outbox: Outbox, jobs: JobQueue, shops: Shops, recheck: Recheck) -> Self {
        ExportService { outbox, jobs, shops, recheck }
    }

    pub(super) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: ExportKind,
        filter: &ExportFilter,
    ) -> Result<Export, Error> {
        principal.may_attempt(&CATALOG_READ)?;
        let row = Export {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            kind: kind.as_str().to_owned(),
            status: "queued".to_owned(),
            filter: serde_json::to_string(filter).map_err(Error::internal)?,
            units: "[]".to_owned(),
            row_count: 0,
            size_bytes: 0,
            error_code: None,
            created_by: principal.user_id(),
            created_at: Timestamp::now(),
            finished_at: None,
        };
        let transaction = tenant.db().begin_write().await?;
        let mine = transaction
            .find::<Export>()
            .filter(Export::CREATED_BY.eq(principal.user_id()))
            .order_desc(Export::ID)
            .select((Export::ID,))
            .all()
            .await?;
        let old = mine.into_iter().skip(usize::try_from(KEPT).unwrap_or(1).saturating_sub(1));
        delete(&transaction, old.map(|(id,)| id).collect()).await?;
        transaction.insert(row.clone()).exec().await?;
        let job = RunExport { export_id: row.id, principal: principal.snapshot() };
        let mut options = EnqueueOptions::default().unique_key(format!("export:{}", row.id));
        options.max_attempts = Some(ATTEMPTS);
        self.jobs.enqueue(&transaction, tenant, &job, options).await?;
        let expire = EnqueueOptions::default()
            .run_at(Timestamp::now() + KEEP)
            .unique_key(format!("expire_export:{}", row.id));
        self.jobs
            .enqueue(&transaction, tenant, &ExpireExport { export_id: row.id }, expire)
            .await?;
        let event = ExportRequested { export_id: row.id, kind: row.kind.clone() };
        let subject = Some(format!("catalog.export:{}", row.id));
        self.outbox
            .record(&transaction, tenant, modules_common::caller::actor(principal), subject, &event)
            .await?;
        transaction.commit().await?;
        Ok(row)
    }

    pub(super) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Export>, Error> {
        principal.may_attempt(&CATALOG_READ)?;
        let read = tenant.db().read_latest();
        let find = read.find::<Export>().filter(Export::CREATED_BY.eq(principal.user_id()));
        find.page(Export::ID, page).await
    }

    /// Lượt của chính người gọi; của người khác báo như không có.
    pub(super) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Export, Error> {
        principal.may_attempt(&CATALOG_READ)?;
        let read = tenant.db().read_latest();
        let find = read.find::<Export>().filter(Export::ID.eq(id));
        let find = find.filter(Export::CREATED_BY.eq(principal.user_id()));
        find.one().await?.ok_or_else(|| not_found(id))
    }

    /// Nội dung file đã sẵn sàng, và tên loại.
    pub(super) async fn download(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(String, Vec<u8>), Error> {
        let export = self.get(tenant, principal, id).await?;
        if export.status != "ready" {
            return Err(Error::conflict(
                "catalog.export_not_ready",
                "The file of this export is not ready: wait until its status is `ready`.",
            ));
        }
        let read = tenant.db().read_latest();
        let units: BTreeSet<Uuid> = serde_json::from_str(&export.units).map_err(Error::internal)?;
        for unit in units {
            scope::read(principal, &read, unit, || not_found(id)).await?;
        }
        let find = read.find::<ExportPart>().filter(ExportPart::EXPORT_ID.eq(id));
        let parts = find.order_asc(ExportPart::SEQ).all().await?;
        Ok((export.kind, parts.into_iter().flat_map(|part| part.data).collect()))
    }

    async fn run(&self, tenant: &TenantContext, job: &RunExport) -> Result<(), Error> {
        let id = job.export_id;
        let read = tenant.db().read_latest();
        let Some(export) = read.find::<Export>().filter(Export::ID.eq(id)).one().await? else {
            return Ok(());
        };
        if export.status != "queued" {
            return Ok(());
        }
        let rights = Rights::Acting;
        let needs = [CATALOG_READ.as_ref()];
        let principal = match job.principal.recheck(tenant, &self.recheck, rights, &needs).await {
            Ok(principal) => principal,
            Err(error)
                if [ACTOR_REVOKED, CREDENTIAL_REVOKED, PERMISSION_REVOKED]
                    .contains(&error.code()) =>
            {
                return self.fail(tenant, id, error.code()).await;
            }
            Err(error) => return Err(error),
        };
        let Some(kind) = ExportKind::parse(&export.kind) else {
            return self.fail(tenant, id, "internal").await;
        };
        let filter: ExportFilter = serde_json::from_str(&export.filter).map_err(Error::internal)?;
        let shop = self.shops.of(tenant).await?;
        let built = match files::build(tenant, &principal, &shop, kind, &filter).await {
            Ok(built) => built,
            // Lỗi của người xuất (quá lớn, hết phạm vi): chạy lại cũng vậy.
            Err(error) if error.kind().status() < 500 => {
                return self.fail(tenant, id, error.code()).await;
            }
            Err(error) => return Err(error),
        };
        let transaction = tenant.db().begin_write().await?;
        let changed = transaction
            .update::<Export>()
            .set(Export::STATUS, "ready".to_owned())
            .set(Export::UNITS, serde_json::to_string(&built.units).map_err(Error::internal)?)
            .set(Export::ROW_COUNT, built.rows)
            .set(Export::SIZE_BYTES, i64::try_from(built.content.len()).map_err(Error::internal)?)
            .set(Export::FINISHED_AT, Some(Timestamp::now()))
            .filter(Export::ID.eq(id))
            .filter(Export::STATUS.eq("queued".to_owned()))
            .exec()
            .await?;
        if changed != 1 {
            return transaction.rollback().await;
        }
        for (seq, data) in (0..).zip(built.content.chunks(PART_BYTES)) {
            let part = ExportPart {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                export_id: id,
                seq,
                data: data.to_vec(),
            };
            transaction.insert(part).exec().await?;
        }
        transaction.commit().await
    }

    async fn fail(&self, tenant: &TenantContext, id: Uuid, code: &str) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Export>()
            .set(Export::STATUS, "failed".to_owned())
            .set(Export::ERROR_CODE, Some(code.to_owned()))
            .set(Export::FINISHED_AT, Some(Timestamp::now()))
            .filter(Export::ID.eq(id))
            .filter(Export::STATUS.eq("queued".to_owned()))
            .exec()
            .await?;
        transaction.commit().await
    }

    pub(super) fn jobs(self: &Arc<Self>) -> [JobRegistration; 2] {
        [
            JobRegistration::new(RunExport::KIND, Arc::new(Runner(self.clone())))
                .timeout(std::time::Duration::from_secs(600)),
            JobRegistration::new(ExpireExport::KIND, Arc::new(Expirer)),
        ]
    }
}

/// Xoá các lượt `ids` cùng nội dung.
pub(crate) async fn delete(transaction: &TenantTx, ids: Vec<Uuid>) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let parts = transaction.delete::<ExportPart>();
    parts.filter(ExportPart::EXPORT_ID.is_in(ids.clone())).exec().await?;
    transaction.delete::<Export>().filter(Export::ID.is_in(ids)).exec().await?;
    Ok(())
}

struct Runner(Arc<ExportService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Runner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: RunExport =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let Some(tenant) = &job.tenant else {
            return Err(Error::internal("an export job without a tenant"));
        };
        self.0.run(tenant, &payload).await
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        tracing::warn!(error, "catalog export job gave up");
        let (Ok(payload), Some(tenant)) =
            (serde_json::from_value::<RunExport>(job.payload.clone()), &job.tenant)
        else {
            return;
        };
        if let Err(error) = self.0.fail(tenant, payload.export_id, "internal").await {
            tracing::warn!(error = %error, "cannot mark a failed catalog export");
        }
    }
}

struct Expirer;

#[autoxide_kernel::async_trait]
impl JobHandler for Expirer {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: ExpireExport =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let transaction = tenant.db().begin_write().await?;
        delete(&transaction, vec![payload.export_id]).await?;
        transaction.commit().await
    }
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.export_not_found", "There is no export `{id}`.").with_param("id", id)
}
