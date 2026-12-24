//! File của giấy tờ: file riêng tư của module `files`, gắn vào khoá `catalog.document:<id>`. Người có quyền xem giấy tờ tải qua module này,
//! không cần là người tải lên; không có địa chỉ công khai nào được trả ra.
//!
//! File bị khoá TRƯỚC khi dòng ghi xong, nên lệnh nào sắp khoá hay sắp bỏ một file cũng xếp trước [`ReleaseDocumentFiles`]: máy chủ chết giữa
//! chừng thì job ấy trả file lại. Mỗi lệnh chỉ thả những file chính nó đụng tới, không đụng file một lệnh khác vừa gắn.

use std::sync::Arc;

use autoxide_files::api::{FileInfo, OpenedFile, RecordKey, Which};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::Document;
use super::service::DocumentService;
use crate::images::{self, FILE_NOT_FOUND, ProductImages, missing, unavailable};

const RECORD_KIND: &str = "catalog.document";
/// PDF hay ảnh quét. Không SVG, HTML: chúng chạy được script.
const TYPES: [&str; 4] = ["application/pdf", "image/png", "image/jpeg", "image/webp"];
/// File đi qua bộ nhớ khi tải xuống nên có trần.
pub(super) const SIZE_MAX: u64 = 20 * 1024 * 1024;
const MAX_ATTEMPTS: i32 = 20;
/// Sau chừng này thì lệnh thêm hay đổi file chắc chắn đã xong hay đã hỏng.
const SETTLED: Duration = Duration::from_hours(1);
/// Số lần gắn lại hay thả lại khi các lệnh khác cứ đổi file của cùng tờ.
const ROUNDS: usize = 3;

fn record(id: Uuid) -> Result<RecordKey, Error> {
    RecordKey::new(RECORD_KIND, id)
}

impl DocumentService {
    /// `file` dùng được làm file của giấy tờ: người gọi xem được nó, đúng kiểu, vừa cỡ, và KHÔNG đang công khai.
    pub(super) async fn check_file(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        file: Uuid,
    ) -> Result<(), Error> {
        let files = self.files.files.as_ref().ok_or_else(unavailable)?;
        let refused = |problem: FieldError| Err(Error::validation(vec![problem]));
        let info: FileInfo = match files.find(tenant, principal, file).await {
            Ok(info) => info,
            Err(error) if error.code() == FILE_NOT_FOUND => return refused(missing("file_id")),
            Err(error) => return Err(error),
        };
        let essence = info.content_type.split(';').next().unwrap_or_default().trim();
        if !TYPES.contains(&essence.to_ascii_lowercase().as_str()) || info.size > SIZE_MAX {
            return refused(
                FieldError::new(
                    "file_id",
                    "not_document",
                    "must be a PDF, PNG, JPEG or WebP file of at most {max_mib} MiB",
                )
                .with_param("max_mib", SIZE_MAX / (1024 * 1024)),
            );
        }
        if !files.public_files(tenant, &[file]).await?.is_empty() {
            return refused(FieldError::new(
                "file_id",
                "public",
                "is public: anyone can download it. Make it private first",
            ));
        }
        Ok(())
    }

    /// Gắn file vào giấy tờ `id` và khoá nó: không ai, kể cả người tải lên, công khai hay chia sẻ nó được nữa. Lỗi thì đã thả nó ra.
    pub(super) async fn attach_file(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        file: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        queue_release(&transaction, tenant, id, vec![file]).await?;
        transaction.commit().await?;
        let locked = self.files.lock_away(tenant, principal, &record(id)?, file).await;
        if locked.is_err() {
            self.release(tenant, modules_common::caller::actor(principal), id, &[file]).await;
        }
        locked
    }

    /// Thả các file trong `files` mà giấy tờ `id` không giữ. Lỗi chỉ ghi log: việc chính đã xong, và job đã xếp sẽ làm lại.
    pub(super) async fn release(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        files: &[Uuid],
    ) {
        if let Err(error) = release(&self.files, tenant, actor, id, files).await {
            tracing::warn!(document_id = %id, %error, "catalog: letting go of a file of a document failed; its job tries again");
        }
    }

    /// Sau khi giấy tờ `id` đã đổi file sang `file`: một lệnh khác từng bỏ đúng file này có thể thả nó SAU khi lệnh này gắn. Còn là file của
    /// tờ mà không còn gắn thì gắn lại; không còn là file của tờ (lệnh sau đã thay) thì thả ra. Giấy tờ đã lưu nên lỗi ở đây chỉ ghi log.
    pub(super) async fn keep_attached(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        file: Uuid,
    ) {
        let done = async {
            let Some(attachments) = self.files.attachments.as_ref() else { return Ok(()) };
            let record = record(id)?;
            for _ in 0..ROUNDS {
                if held(tenant, id).await? != Some(file) {
                    return release(
                        &self.files,
                        tenant,
                        modules_common::caller::actor(principal),
                        id,
                        &[file],
                    )
                    .await;
                }
                if images::linked(attachments.as_ref(), tenant, &record).await?.contains(&file) {
                    return Ok(());
                }
                self.files.lock_away(tenant, principal, &record, file).await?;
            }
            Ok::<(), Error>(())
        };
        if let Err(error) = done.await {
            tracing::warn!(document_id = %id, %error, "catalog: attaching the file of a document again failed");
        }
    }

    /// Nội dung file `file` của giấy tờ `id`; bên gọi đã kiểm quyền xem giấy tờ.
    pub(super) async fn read_file(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        file: Uuid,
    ) -> Result<(FileInfo, Vec<u8>), Error> {
        let attachments = self.files.attachments.as_ref().ok_or_else(unavailable)?;
        let OpenedFile { info, mut content, .. } =
            attachments.open(tenant, &record(id)?, file).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = content.next().await {
            let chunk = chunk?;
            if (bytes.len() + chunk.len()) as u64 > SIZE_MAX {
                return Err(Error::internal("the file of a document is larger than it may be"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((info, bytes))
    }
}

/// File giấy tờ `id` đang giữ; không còn tờ ấy thì như không giữ file nào.
async fn held(tenant: &TenantContext, id: Uuid) -> Result<Option<Uuid>, Error> {
    let read = tenant.db().read_latest();
    let find = read.find::<Document>().filter(Document::ID.eq(id));
    Ok(find.select((Document::FILE_ID,)).all().await?.pop().and_then(|(file,)| file))
}

async fn release(
    images: &ProductImages,
    tenant: &TenantContext,
    actor: Actor,
    id: Uuid,
    files: &[Uuid],
) -> Result<(), Error> {
    let Some(closer) = &images.closer else { return Ok(()) };
    let held = held(tenant, id).await?;
    let unused: Vec<Uuid> = files.iter().copied().filter(|file| Some(*file) != held).collect();
    if !unused.is_empty() {
        closer.withdraw(tenant, actor, &record(id)?, Which::Only(&unused)).await?;
    }
    if unused.len() < files.len() && holder_erased(tenant, id).await? {
        closer.unkeep(tenant, actor, &record(id)?, Which::All).await?;
    }
    Ok(())
}

/// Giấy đã thôi dùng và tên người đứng tên đã xoá theo yêu cầu: bản quét thường cũng mang tên đó, nên người có quyền trên file phải xoá được nó.
async fn holder_erased(tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
    let read = tenant.db().read_latest();
    let find = read.find::<Document>().filter(Document::ID.eq(id));
    let find = find.filter(Document::HOLDER.eq(String::new()));
    find.filter(Document::WITHDRAWN_ON.is_not_null()).exists().await
}

/// Thả những file trong `file_ids` mà giấy tờ `document_id` không giữ; file nó còn giữ thì cho xoá lại khi tên người đứng tên đã xoá.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ReleaseDocumentFiles {
    pub document_id: Uuid,
    pub file_ids: Vec<Uuid>,
}

impl Job for ReleaseDocumentFiles {
    const KIND: &'static str = "catalog.release_document_files";
}

/// Xếp trong `transaction`, chạy khi mọi lệnh đang dở lúc này chắc chắn đã xong.
pub(super) async fn queue_release(
    transaction: &TenantTx,
    tenant: &TenantContext,
    document_id: Uuid,
    file_ids: Vec<Uuid>,
) -> Result<(), Error> {
    queue(transaction, tenant, document_id, file_ids, Timestamp::now() + SETTLED).await
}

/// Xếp trong `transaction` vừa xoá tên người đứng tên của giấy đã thôi dùng `document`.
pub(crate) async fn queue_holder_erased(
    transaction: &TenantTx,
    tenant: &TenantContext,
    document: &Document,
) -> Result<(), Error> {
    let Some(file) = document.file_id else { return Ok(()) };
    queue(transaction, tenant, document.id, vec![file], Timestamp::now()).await
}

async fn queue(
    transaction: &TenantTx,
    tenant: &TenantContext,
    document_id: Uuid,
    file_ids: Vec<Uuid>,
    at: Timestamp,
) -> Result<(), Error> {
    let options = EnqueueOptions::default().max_attempts(MAX_ATTEMPTS).run_at(at);
    let job = ReleaseDocumentFiles { document_id, file_ids };
    JobQueue::new("catalog").enqueue(transaction, tenant, &job, options).await?;
    Ok(())
}

pub(super) fn job(images: &ProductImages) -> JobRegistration {
    JobRegistration::new(ReleaseDocumentFiles::KIND, Arc::new(Releaser(images.clone())))
}

struct Releaser(ProductImages);

#[autoxide_kernel::async_trait]
impl JobHandler for Releaser {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let ReleaseDocumentFiles { document_id, file_ids } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        release(&self.0, tenant, Actor::system(), document_id, &file_ids).await
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        tracing::error!(job_id = %job.id, error, "files no document holds any more are still locked away: run the job again (dead-letter queue)");
    }
}
