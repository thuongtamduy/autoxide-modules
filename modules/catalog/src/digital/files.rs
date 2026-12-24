//! Phần chạm module `files`: nhận file để bán, mở nó, gỡ nó.
//!
//! Thứ tự khi thêm: kiểm quyền → file xem được và chưa công khai → gắn vào bản ghi MỚI (`catalog.digital_file:<id>`, chưa ai khác biết) → `hide` →
//! ghi dòng. Lệnh ghi hỏng thì gỡ (`withdraw`). Mỗi phiên bản một bản ghi riêng nên không có lần đối chiếu nào gỡ nhầm file của lệnh khác. Tách khách: core mang
//! file theo bản ghi, dựa vào ID dòng.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_files::api::{FileInfo, OpenedFile, RecordKey, Which};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{DigitalEdit, DigitalFile, NewFile};
use crate::entity::Product;
use crate::images::{FILE_NOT_FOUND, ProductImages, missing, unavailable};
use crate::permissions::{CATALOG_DIGITAL_READ, CATALOG_DIGITAL_WRITE};
use crate::products::{Kind, ProductFull, ProductService, not_found};
use crate::products_edit::Edit;
use crate::scope;

const RECORD_KIND: &str = "catalog.digital_file";
const MAX_ATTEMPTS: i32 = 20;
/// Sau chừng này thì lệnh thêm file chắc chắn đã xong hay đã hỏng.
const SETTLED: Duration = Duration::from_hours(1);
/// Số dòng mỗi job gỡ.
const PER_JOB: usize = 200;

fn record(id: Uuid) -> Result<RecordKey, Error> {
    RecordKey::new(RECORD_KIND, id)
}

/// Mở file của dòng `file`. Bên gọi đã xét người này được tải nó.
pub(crate) async fn open(
    images: &ProductImages,
    tenant: &TenantContext,
    file: &DigitalFile,
) -> Result<OpenedFile, Error> {
    let attachments = images.attachments.as_ref().ok_or_else(unavailable)?;
    let opened = attachments.open(tenant, &record(file.id)?, file.file_id).await;
    opened.map_err(|error| told(file.id, error))
}

/// Lỗi của `files` khi mở file của dòng `id`, viết lại: câu và tham số của nó nêu ID file, thứ người mua không được biết.
fn told(id: Uuid, error: Error) -> Error {
    if !error.code().starts_with("files.") {
        return error;
    }
    if error.code() == "files.scan_pending" {
        return Error::conflict(
            "catalog.digital_file_checking",
            "The file `{id}` is being checked for viruses; try again in a few minutes.",
        )
        .with_param("id", id);
    }
    tracing::error!(digital_file_id = %id, code = error.code(), "a file sold cannot be downloaded: infected, not checked, or gone from `files`");
    Error::not_found(
        "catalog.digital_file_unavailable",
        "The content of the file `{id}` cannot be downloaded.",
    )
    .with_param("id", id)
}

/// Trong mọi lỗi của `files` khi thêm file: không tìm thấy thì nói ở trường.
fn at_field(error: Error) -> Error {
    if error.code() == FILE_NOT_FOUND {
        return Error::validation(vec![missing("file_id")]);
    }
    error
}

impl ProductService {
    /// Thêm file `file_id` vào biến thể; `item_id`: phiên bản mới của file đó.
    #[allow(clippy::too_many_arguments)] // Như `edit`, thêm file và chỗ đặt nó.
    pub(crate) async fn add_digital_file(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        product_id: Uuid,
        variant_id: Uuid,
        file_id: Uuid,
        item_id: Option<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<ProductFull, Error> {
        // Kiểm quyền trước khi chạm `files`; `edit` kiểm lại trong transaction.
        let read = tenant.db().read_latest();
        let found = read.find::<Product>().filter(Product::ID.eq(product_id)).one().await?;
        let hidden = || not_found(product_id);
        let product = found.ok_or_else(hidden)?;
        let permission = &CATALOG_DIGITAL_WRITE;
        scope::early(principal, &read, permission, product.org_id, hidden).await?;
        if product.kind != Kind::Digital.as_str() {
            return Err(super::digital_only());
        }
        let info = self.check_digital(tenant, principal, file_id).await?;
        let new = NewFile {
            id: Uuid::now_v7(),
            item_id,
            file_id,
            name: info.name,
            content_type: info.content_type,
            size_bytes: i64::try_from(info.size).map_err(Error::internal)?,
            sha256: info.sha256,
        };
        let id = new.id;
        // Trước khi giữ file: máy chủ chết giữa chừng thì job này trả nó lại. Dòng đã ghi thì job không làm gì.
        let transaction = tenant.db().begin_write().await?;
        queue_drop_at(&transaction, tenant, vec![id], Some(Timestamp::now() + SETTLED)).await?;
        transaction.commit().await?;
        let added = async {
            self.images.lock_away(tenant, principal, &record(id)?, file_id).await?;
            let edit = Edit::Digital(variant_id, DigitalEdit::Add(new));
            self.edit(tenant, principal, product_id, edit, expected).await
        };
        let added = added.await;
        // Lỗi mà dòng vẫn có (mất kết nối đúng lúc commit): file đã bán, không được gỡ. Không đọc được thì để job xét.
        if added.is_err() && matches!(rows_of(tenant, &[id]).await, Ok(rows) if rows.is_empty()) {
            self.images
                .withdraw_now(tenant, modules_common::caller::actor(principal), RECORD_KIND, id)
                .await;
        }
        added
    }

    async fn check_digital(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        file_id: Uuid,
    ) -> Result<FileInfo, Error> {
        let files = self.images.files.as_ref().ok_or_else(unavailable)?;
        let info = files.find(tenant, principal, file_id).await.map_err(at_field)?;
        // File đang công khai thì ai cũng có thể đã tải: người bán phải biết, không lặng lẽ đóng nó.
        if !self.images.public(tenant, [file_id]).await?.is_empty() {
            return Err(Error::validation(vec![FieldError::new(
                "file_id",
                "public",
                "is public: anyone can download it. Make it private first",
            )]));
        }
        Ok(info)
    }

    /// Biến thể `variant_id` của sản phẩm người gọi xem được file.
    async fn digital_product(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        product_id: Uuid,
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let found = read.find::<Product>().filter(Product::ID.eq(product_id)).one().await?;
        let hidden = || not_found(product_id);
        let product = found.ok_or_else(hidden)?;
        scope::early(principal, &read, &CATALOG_DIGITAL_READ, product.org_id, hidden).await
    }

    /// Một trang phiên bản file của biến thể, thêm sau trước. `offered`: chỉ bản đang bán.
    pub(crate) async fn list_digital_files(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        (product_id, variant_id): (Uuid, Uuid),
        offered: bool,
        page: &PageRequest,
    ) -> Result<Page<DigitalFile>, Error> {
        self.digital_product(tenant, principal, product_id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<DigitalFile>().filter(DigitalFile::VARIANT_ID.eq(variant_id));
        let mut find = find.filter(DigitalFile::PRODUCT_ID.eq(product_id));
        if offered {
            find = find.filter(DigitalFile::ENDED_AT.is_null());
        }
        find.page(DigitalFile::ID, page).await
    }

    /// Mở một phiên bản cho người của cửa hàng xem lại, kể cả bản đã thu hồi.
    pub(crate) async fn open_for_staff(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        (product_id, variant_id): (Uuid, Uuid),
        id: Uuid,
    ) -> Result<OpenedFile, Error> {
        self.digital_product(tenant, principal, product_id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<DigitalFile>().filter(DigitalFile::ID.eq(id));
        let find = find.filter(DigitalFile::VARIANT_ID.eq(variant_id));
        let found = find.filter(DigitalFile::PRODUCT_ID.eq(product_id)).one().await?;
        open(&self.images, tenant, &found.ok_or_else(|| super::not_found(id))?).await
    }
}

/// Gỡ file của các dòng đã xoá (hay không ghi được) khỏi module `files`; dòng đã thu hồi thì chỉ thôi giữ: không ai được tải nó nữa, nên cửa hàng
/// xoá được file có mã độc hay đưa nhầm. Chỉ mang ID dòng, đọc lại lúc chạy: dòng còn dùng thì không đụng.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct DropDigitalFiles {
    pub ids: Vec<Uuid>,
}

impl Job for DropDigitalFiles {
    const KIND: &'static str = "catalog.drop_digital_files";
}

/// Xếp job trong `transaction` vừa xoá hay thu hồi các dòng `ids`.
pub(super) async fn queue_drop(
    transaction: &TenantTx,
    tenant: &TenantContext,
    ids: Vec<Uuid>,
) -> Result<(), Error> {
    queue_drop_at(transaction, tenant, ids, None).await
}

/// Các dòng còn trong `ids`, kèm lúc thu hồi.
async fn rows_of(
    tenant: &TenantContext,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Option<Timestamp>>, Error> {
    let read = tenant.db().read_latest();
    let find = read.find::<DigitalFile>().filter(DigitalFile::ID.is_in(ids.iter().copied()));
    let rows = find.select((DigitalFile::ID, DigitalFile::RECALLED_AT)).all().await?;
    Ok(rows.into_iter().collect())
}

async fn queue_drop_at(
    transaction: &TenantTx,
    tenant: &TenantContext,
    ids: Vec<Uuid>,
    at: Option<Timestamp>,
) -> Result<(), Error> {
    for chunk in ids.chunks(PER_JOB) {
        let mut options = EnqueueOptions::default().max_attempts(MAX_ATTEMPTS);
        if let Some(at) = at {
            options = options.run_at(at);
        }
        let job = DropDigitalFiles { ids: chunk.to_vec() };
        JobQueue::new("catalog").enqueue(transaction, tenant, &job, options).await?;
    }
    Ok(())
}

pub(super) fn job(images: &ProductImages) -> JobRegistration {
    JobRegistration::new(DropDigitalFiles::KIND, Arc::new(Dropper(images.clone())))
}

struct Dropper(ProductImages);

#[autoxide_kernel::async_trait]
impl JobHandler for Dropper {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let Some(closer) = &self.0.closer else { return Ok(()) };
        let payload: DropDigitalFiles =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let rows = rows_of(tenant, &payload.ids).await?;
        for id in payload.ids {
            let record = record(id)?;
            match rows.get(&id) {
                None => {
                    closer.withdraw(tenant, Actor::system(), &record, Which::All).await?;
                }
                Some(Some(_)) => {
                    closer.unkeep(tenant, Actor::system(), &record, Which::All).await?;
                }
                Some(None) => {}
            }
        }
        Ok(())
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        tracing::error!(job_id = %job.id, error, "files of a deleted or recalled digital product are still held, private: run the job again (dead-letter queue)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lỗi của `files` nêu ID file; người mua chỉ thấy ID dòng.
    #[test]
    fn loi_khong_neu_id_file() {
        let (row, file) = (Uuid::from_u128(1), Uuid::from_u128(0xf11e));
        for (code, expected) in [
            ("files.scan_pending", "catalog.digital_file_checking"),
            ("files.infected", "catalog.digital_file_unavailable"),
            ("files.scan_failed", "catalog.digital_file_unavailable"),
            ("files.file_not_found", "catalog.digital_file_unavailable"),
        ] {
            let error = Error::conflict(code, "File `{id}`.").with_param("id", file);
            let told = told(row, error);
            assert_eq!(told.code(), expected);
            assert!(!format!("{told:?}").contains(&file.to_string()), "{told:?}");
        }
        assert_eq!(told(row, Error::conflict("db.busy", "x")).code(), "db.busy");
    }
}
