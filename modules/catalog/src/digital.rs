//! Hàng số (sản phẩm loại `digital`): file bán của từng biến thể và điều kiện tải (số lượt, số ngày, có được bản mới không).
//!
//! - **File bán không bao giờ công khai.** Mỗi phiên bản file là một bản ghi `catalog.digital_file:<id dòng>` của module `files`: gắn xong là
//!   `hide` ngay, TRƯỚC khi có dòng nào trỏ tới nó. Từ đó core đóng địa chỉ công khai và link chia sẻ đang có, và từ chối mọi lệnh công khai
//!   hay chia sẻ file đó (409 `files.file_withheld`), kể cả của người tải lên.
//! - **Tên, ID, địa chỉ file chỉ ra ở `digital/http.rs`** (và tool cùng quyền), cần `catalog.digital.read`. Nơi khác (sản phẩm, trang công khai, event, file CSV) chỉ
//!   có SỐ file và điều kiện tải. Thêm chỗ trả [`DigitalFile`] thì phải kiểm quyền đó.
//! - **Thay file là thêm một phiên bản**, bản cũ còn nguyên cho người đã mua. Người mua được bản nào: MỘT hàm, [`allowed`].
//! - Module không biết ai đã mua: `orders` chép điều kiện lúc thu tiền, đếm lượt, xét hạn, rồi mới gọi `api::Catalog::open_digital_file`.
//! - Một phần của khối sản phẩm: sửa qua `ProductService::edit`, cùng phiên bản. Hàng số không giao hàng, không vào kho (`variants_facts::ensure_fits`).

pub(crate) mod entity;
mod events;
pub(crate) mod files;
mod http;
#[cfg(test)]
pub(crate) mod tests;
mod tools;

use std::collections::BTreeSet;

use autoxide_kernel::db::{AcceptedBy, Queries, RecordInfo, Tenant, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

pub(crate) use entity::DigitalFile;
pub(crate) use http::{DownloadTermsResponse, PublicDownloadResponse};

use crate::Core;
use crate::api::DigitalUpdates;
use crate::categories::fail_if;
use crate::entity::{Product, Variant};
use crate::products::{Kind, ProductFull};
use crate::products_edit::Patch;
use events::{DigitalGoodsChanged, DigitalSnapshot, DigitalVersionSnapshot};

/// Số file đang bán tối đa của một biến thể, và số phiên bản tối đa của một file.
pub(crate) const FILES_MAX: usize = 20;
pub(crate) const VERSIONS_MAX: i32 = 200;
/// Mọi phiên bản của một biến thể cộng lại, kể cả đã thôi bán: khối sản phẩm đọc hết chúng.
const ROWS_MAX: usize = 500;
const DOWNLOADS_MAX: i32 = 1_000;
const DAYS_MAX: i32 = 3_650;

/// Khai thêm vào manifest: record, event.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.records([RecordInfo::of::<DigitalFile>()]).events(events::all())
}

/// Đăng ký route, tool MCP, job.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    context.job(files::job(&core.images))?;
    context.tools(tools::all(&core.products))?;
    context.routes(http::routes(core.products.clone()))
}

/// Điều kiện tải của một biến thể.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Terms {
    pub max_downloads: Option<i32>,
    pub valid_days: Option<i32>,
    pub updates: DigitalUpdates,
}

impl Terms {
    pub(crate) fn of(row: &Variant) -> Terms {
        Terms {
            max_downloads: row.download_max,
            valid_days: row.download_days,
            // Giá trị lạ (không thể có) thì theo bản hẹp hơn.
            updates: DigitalUpdates::parse(&row.download_updates)
                .unwrap_or(DigitalUpdates::BoughtVersion),
        }
    }
}

/// File đã kiểm và gắn xong, chờ thành một dòng (`files.rs`).
#[derive(Debug, Clone)]
pub(crate) struct NewFile {
    /// ID của dòng, cũng là bản ghi mà file đang gắn vào.
    pub id: Uuid,
    /// Phiên bản mới của file nào; `None`: file mới.
    pub item_id: Option<Uuid>,
    pub file_id: Uuid,
    pub name: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub(crate) enum DigitalEdit {
    Add(NewFile),
    /// Thôi bán file của dòng này: người mua sau không có nó, người đã mua vẫn tải được.
    Stop(Uuid),
    /// Thu hồi một phiên bản: không ai tải được nữa, kể cả người đã mua.
    Recall(Uuid),
    Terms {
        max_downloads: Patch<i32>,
        valid_days: Patch<i32>,
        updates: Option<String>,
    },
}

/// Mọi phiên bản file của `product`, theo thứ tự thêm. Không truy vấn khi nó không phải hàng số.
pub(crate) async fn of_product<D: Queries + Sync>(
    db: &D,
    product: &Product,
) -> Result<Vec<DigitalFile>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    if product.kind != Kind::Digital.as_str() {
        return Ok(Vec::new());
    }
    let find = db.find::<DigitalFile>().filter(DigitalFile::PRODUCT_ID.eq(product.id));
    find.order_asc(DigitalFile::ID).all().await
}

/// File đang bán của biến thể `variant_id`.
pub(crate) fn offered(
    files: &[DigitalFile],
    variant_id: Uuid,
) -> impl Iterator<Item = &DigitalFile> {
    files.iter().filter(move |file| file.variant_id == variant_id && file.ended_at.is_none())
}

/// Các phiên bản người đã mua `bought` được tải, trong `versions` (mọi phiên bản của các file đó): đúng bản đã mua; với
/// [`DigitalUpdates::NewerVersions`] thì cả các bản sau của cùng file. Bản bị thu hồi thì không ai tải được, và người mua nó được các bản sau dù điều kiện
/// thế nào: họ đã trả tiền cho file đó.
pub(crate) fn allowed<'a>(
    versions: &'a [DigitalFile],
    bought: &BTreeSet<Uuid>,
    updates: DigitalUpdates,
) -> Vec<&'a DigitalFile> {
    let open = versions.iter().filter(|file| file.recalled_at.is_none());
    let open = open.filter(|file| {
        let mut own =
            versions.iter().filter(|one| bought.contains(&one.id) && one.item_id == file.item_id);
        own.any(|one| {
            let newer = updates == DigitalUpdates::NewerVersions || one.recalled_at.is_some();
            one.id == file.id || (newer && file.version > one.version)
        })
    });
    open.collect()
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.digital_file_not_found", "The variant has no file `{id}`.")
        .with_param("id", id)
}

fn digital_only() -> Error {
    Error::conflict(
        "catalog.digital_only",
        "Only a product of the kind `digital` has files to download and terms for them.",
    )
}

/// Làm `edit` trên biến thể `variant_id` (đã xét là của `full`). `None`: không đổi gì.
pub(crate) async fn change(
    transaction: &TenantTx,
    tenant: &TenantContext,
    full: &mut ProductFull,
    variant_id: Uuid,
    edit: DigitalEdit,
    now: Timestamp,
) -> Result<Option<DigitalGoodsChanged>, Error> {
    if full.product.kind != Kind::Digital.as_str() {
        return Err(digital_only());
    }
    let mut before = snapshot(full, variant_id);
    match edit {
        DigitalEdit::Add(new) => add(transaction, full, variant_id, new, now).await?,
        DigitalEdit::Stop(id) => {
            let file = find(full, variant_id, id)?;
            if file.ended_at.is_some() {
                return Ok(None);
            }
            if full.product.first_active_at.is_none() {
                // Chưa từng bán thì không ai cần nó nữa.
                let item = file.item_id;
                let gone: Vec<Uuid> = full
                    .digital
                    .iter()
                    .filter(|one| one.item_id == item)
                    .map(|one| one.id)
                    .collect();
                delete(transaction, tenant, full, gone).await?;
            } else {
                end(transaction, full, id, now, false).await?;
            }
        }
        DigitalEdit::Recall(id) => {
            if find(full, variant_id, id)?.recalled_at.is_some() {
                return Ok(None);
            }
            end(transaction, full, id, now, true).await?;
            files::queue_drop(transaction, tenant, vec![id]).await?;
        }
        DigitalEdit::Terms { max_downloads, valid_days, updates } => {
            set_terms(transaction, full, variant_id, max_downloads, valid_days, updates).await?;
        }
    }
    let mut after = snapshot(full, variant_id);
    let changed = before != after;
    // Event không chở cả lịch sử: bỏ bản đã thôi bán từ trước mà lệnh này không chạm.
    let old = |one: &DigitalVersionSnapshot, other: &[DigitalVersionSnapshot]| {
        !one.offered && other.contains(one)
    };
    let was = before.versions.clone();
    before.versions.retain(|one| !old(one, &after.versions));
    after.versions.retain(|one| !old(one, &was));
    Ok(changed.then(|| DigitalGoodsChanged(Change::updated(before, after))))
}

fn find(full: &ProductFull, variant_id: Uuid, id: Uuid) -> Result<&DigitalFile, Error> {
    let mut files = full.digital.iter();
    files.find(|one| one.id == id && one.variant_id == variant_id).ok_or_else(|| not_found(id))
}

async fn add(
    transaction: &TenantTx,
    full: &mut ProductFull,
    variant_id: Uuid,
    new: NewFile,
    now: Timestamp,
) -> Result<(), Error> {
    let of_item = |item: Uuid| {
        let versions = full.digital.iter();
        versions.filter(move |one| one.variant_id == variant_id && one.item_id == item)
    };
    let (item_id, version) = match new.item_id {
        // Kể cả file đã thôi bán hay vừa bị thu hồi: thêm phiên bản là bán lại nó.
        Some(item) => {
            let latest =
                of_item(item).map(|one| one.version).max().ok_or_else(|| not_found(item))?;
            (item, latest + 1)
        }
        None => (new.id, 1),
    };
    let mut problems = Vec::new();
    let others = || offered(&full.digital, variant_id).filter(|one| one.item_id != item_id);
    if others().count() >= FILES_MAX {
        problems.push(
            FieldError::new("file_id", "too_many", "a variant has at most {max} files")
                .with_param("max", FILES_MAX),
        );
    }
    if full.digital.iter().filter(|one| one.variant_id == variant_id).count() >= ROWS_MAX {
        problems.push(
            FieldError::new(
                "file_id",
                "too_many_kept",
                "a variant keeps at most {max} versions, those no longer sold included",
            )
            .with_param("max", ROWS_MAX),
        );
    }
    if version > VERSIONS_MAX {
        problems.push(
            FieldError::new("file_id", "too_many_versions", "a file has at most {max} versions")
                .with_param("max", VERSIONS_MAX),
        );
    }
    if offered(&full.digital, variant_id).any(|one| one.file_id == new.file_id) {
        problems.push(FieldError::new("file_id", "duplicate", "the variant already has this file"));
    }
    fail_if(problems)?;
    let current: Vec<Uuid> =
        of_item(item_id).filter(|one| one.ended_at.is_none()).map(|one| one.id).collect();
    for old in current {
        end(transaction, full, old, now, false).await?;
    }
    let row = DigitalFile {
        id: new.id,
        tenant_id: full.product.tenant_id,
        product_id: full.product.id,
        variant_id,
        item_id,
        version,
        file_id: new.file_id,
        name: new.name,
        content_type: new.content_type,
        size_bytes: new.size_bytes,
        sha256: new.sha256,
        created_at: now,
        ended_at: None,
        recalled_at: None,
    };
    transaction.insert(row.clone()).exec().await?;
    full.digital.push(row);
    Ok(())
}

/// Thôi bán phiên bản `id`; `recall`: thu hồi luôn.
async fn end(
    transaction: &TenantTx,
    full: &mut ProductFull,
    id: Uuid,
    now: Timestamp,
    recall: bool,
) -> Result<(), Error> {
    let Some(file) = full.digital.iter_mut().find(|one| one.id == id) else { return Ok(()) };
    file.ended_at = file.ended_at.or(Some(now));
    file.recalled_at = file.recalled_at.or(recall.then_some(now));
    transaction
        .update::<DigitalFile>()
        .set(DigitalFile::ENDED_AT, file.ended_at)
        .set(DigitalFile::RECALLED_AT, file.recalled_at)
        .filter(DigitalFile::ID.eq(id))
        .exec()
        .await?;
    Ok(())
}

async fn set_terms(
    transaction: &TenantTx,
    full: &mut ProductFull,
    variant_id: Uuid,
    max_downloads: Patch<i32>,
    valid_days: Patch<i32>,
    updates: Option<String>,
) -> Result<(), Error> {
    let Some(variant) = full.variants.iter_mut().find(|one| one.row.id == variant_id) else {
        return Ok(());
    };
    let mut terms = Terms::of(&variant.row);
    terms.max_downloads = max_downloads.unwrap_or(terms.max_downloads);
    terms.valid_days = valid_days.unwrap_or(terms.valid_days);
    let mut problems = Vec::new();
    for (field, value, max) in [
        ("max_downloads", terms.max_downloads, DOWNLOADS_MAX),
        ("valid_days", terms.valid_days, DAYS_MAX),
    ] {
        if value.is_some_and(|value| !(1..=max).contains(&value)) {
            problems
                .push(FieldError::new(field, "range", "must be 1 to {max}").with_param("max", max));
        }
    }
    if let Some(raw) = updates {
        match DigitalUpdates::parse(&raw) {
            Some(updates) => terms.updates = updates,
            None => problems.push(FieldError::new(
                "updates",
                "one_of",
                "must be `bought_version` or `newer_versions`",
            )),
        }
    }
    fail_if(problems)?;
    let row = &mut variant.row;
    row.download_max = terms.max_downloads;
    row.download_days = terms.valid_days;
    row.download_updates = terms.updates.as_str().to_owned();
    transaction
        .update::<Variant>()
        .set(Variant::DOWNLOAD_MAX, row.download_max)
        .set(Variant::DOWNLOAD_DAYS, row.download_days)
        .set(Variant::DOWNLOAD_UPDATES, row.download_updates.clone())
        .filter(Variant::ID.eq(variant_id))
        .exec()
        .await?;
    Ok(())
}

/// Xoá hẳn các dòng `ids`, và xếp job gỡ file của chúng khỏi module `files`.
async fn delete(
    transaction: &TenantTx,
    tenant: &TenantContext,
    full: &mut ProductFull,
    ids: Vec<Uuid>,
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    full.digital.retain(|one| !ids.contains(&one.id));
    let of_ids = DigitalFile::ID.is_in(ids.clone());
    transaction.delete::<DigitalFile>().filter(of_ids).exec().await?;
    files::queue_drop(transaction, tenant, ids).await
}

/// Xoá file của biến thể vừa bị xoá (chỉ sản phẩm chưa từng mở bán mới xoá được biến thể).
pub(crate) async fn drop_variant(
    transaction: &TenantTx,
    tenant: &TenantContext,
    full: &mut ProductFull,
    variant_id: Uuid,
) -> Result<(), Error> {
    let own = full.digital.iter().filter(|one| one.variant_id == variant_id);
    let own = own.map(|one| one.id).collect();
    delete(transaction, tenant, full, own).await
}

/// Xoá file của các sản phẩm `products` bị xoá hẳn (chưa từng mở bán nên không ai đã mua).
pub(crate) async fn erase(
    transaction: &TenantTx,
    tenant: &TenantContext,
    products: &[Uuid],
) -> Result<(), Error> {
    let of_products = || DigitalFile::PRODUCT_ID.is_in(products.to_vec());
    let rows = transaction.find::<DigitalFile>().filter(of_products());
    let ids: Vec<Uuid> =
        rows.select((DigitalFile::ID,)).all().await?.into_iter().map(|(id,)| id).collect();
    if ids.is_empty() {
        return Ok(());
    }
    transaction.delete::<DigitalFile>().filter(of_products()).exec().await?;
    files::queue_drop(transaction, tenant, ids).await
}

/// Chỉ hàng số có file và điều kiện tải. File đã bán thì giữ cả khi thôi bán nó, nên sản phẩm từng bán file không đổi loại được nữa.
pub(crate) fn ensure_fits(full: &ProductFull) -> Result<(), Error> {
    if full.product.kind == Kind::Digital.as_str() {
        return Ok(());
    }
    let limited = |row: &Variant| row.download_max.is_some() || row.download_days.is_some();
    if full.digital.is_empty() && !full.variants.iter().any(|one| limited(&one.row)) {
        return Ok(());
    }
    Err(Error::conflict(
        "catalog.has_digital_files",
        "The product has files to download or limits for them, so it stays of the kind `digital`; remove them first. What \
         has been sold cannot be removed.",
    ))
}

/// Số biến thể đang bật mà chưa có file nào để bán.
pub(crate) fn without_files(full: &ProductFull) -> usize {
    if full.product.kind != Kind::Digital.as_str() {
        return 0;
    }
    let active = full.variants.iter().filter(|variant| variant.row.active);
    active.filter(|variant| offered(&full.digital, variant.row.id).next().is_none()).count()
}

/// Không tên, không ID file của module `files`: event tới cả webhook và nhật ký.
fn snapshot(full: &ProductFull, variant_id: Uuid) -> DigitalSnapshot {
    let variant = full.variants.iter().find(|one| one.row.id == variant_id);
    let terms = variant.map(|one| Terms::of(&one.row));
    let versions = full.digital.iter().filter(|one| one.variant_id == variant_id);
    let versions = versions.map(|one| DigitalVersionSnapshot {
        id: one.id,
        item_id: one.item_id,
        version: one.version,
        offered: one.ended_at.is_none(),
        recalled: one.recalled_at.is_some(),
    });
    DigitalSnapshot {
        org_id: full.product.org_id,
        product_id: full.product.id,
        variant_id,
        max_downloads: terms.and_then(|terms| terms.max_downloads),
        valid_days: terms.and_then(|terms| terms.valid_days),
        updates: terms.map(|terms| terms.updates.as_str().to_owned()).unwrap_or_default(),
        versions: versions.collect(),
    }
}
