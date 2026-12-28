//! Ảnh sản phẩm, ảnh danh mục, logo thương hiệu: file của module `files` (core), module chỉ giữ ID.
//!
//! - Địa chỉ công khai và các cỡ lấy qua MỘT hàm, [`ProductImages::public`], mỗi lần đọc, không lưu gì: ảnh thôi công khai thì biến
//!   khỏi website ngay, ảnh thu nhỏ dựng xong sau lúc tải lên thì tự có thêm cỡ.
//! - Hàng bị xoá hay thôi có trang thì ảnh của nó cũng thôi mở được bằng địa chỉ riêng: `closing.rs`.
//! - File gắn vào khoá `catalog.product:<id>` (`catalog.category:<id>`, `catalog.brand:<id>`: `seo/service.rs`) để nó thuộc sản phẩm, không mất khi tài khoản người tải lên bị xoá. Gắn TRƯỚC khi
//!   ghi (file đang được trỏ tới luôn có liên kết), gỡ file không còn dùng sau khi ghi và lần nữa khi nhận event của chính module
//!   (event được gửi lại khi hỏng, nên không còn liên kết thừa mãi).
//! - Module `files` không chạy: không đặt được ảnh, phần còn lại của sản phẩm vẫn chạy.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use autoxide_files::api::{Attachments, Files, PublicFile, RecordFiles, RecordKey, Which};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Delivered, Event as _, EventHandler};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::caller::doer;
use uuid::Uuid;

use crate::ai_label;
use crate::categories::fail_if;
use crate::closing::{self, PRODUCT_KIND};
use crate::config::Shops;
use crate::entity::{Product, ProductImage};
use crate::events::{ProductPurged, ProductUpdated, product_of};
use crate::products::{IMAGES_MAX, ProductFull, ProductService, not_found};
use crate::products_check as check;
use crate::products_edit::Edit;

/// Mã lỗi của `files` cho file không có hay không được xem.
pub(crate) const FILE_NOT_FOUND: &str = "files.file_not_found";
/// Ảnh mà trình duyệt nào cũng hiện được. Không SVG: nó chạy được script.
const IMAGE_TYPES: [&str; 5] = ["image/png", "image/jpeg", "image/gif", "image/webp", "image/avif"];
/// Số ID mỗi lần hỏi `Files::public_files`, `public_now` (giới hạn của chúng).
const IDS_PER_CALL: usize = 200;
const PAGE: u32 = 100;

/// Ảnh công khai theo ID file: địa chỉ, rộng, cao, các cỡ nhỏ hơn; file không công khai thì không có trong đây.
pub(crate) type Urls = HashMap<Uuid, PublicFile>;

#[derive(Clone, Default)]
pub(crate) struct ProductImages {
    pub(crate) files: Option<Arc<dyn Files>>,
    pub(crate) attachments: Option<Arc<dyn Attachments>>,
    /// Để đóng / mở ảnh theo bản ghi (`closing.rs`); `None` (test dựng service tay): không làm gì.
    pub(crate) closer: Option<RecordFiles>,
    /// Để biết luật có đang áp dụng không (`rules/display.rs`); `None` như trên.
    pub(crate) shops: Option<Shops>,
}

impl ProductImages {
    pub(crate) fn new(
        files: Option<Arc<dyn Files>>,
        attachments: Option<Arc<dyn Attachments>>,
        closer: Option<RecordFiles>,
        shops: Option<Shops>,
    ) -> Self {
        ProductImages { files, attachments, closer, shops }
    }

    /// Những file công khai trong `ids`. Không ID nào thì không hỏi.
    pub(crate) async fn public(
        &self,
        tenant: &TenantContext,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<Urls, Error> {
        let mut urls = Urls::new();
        let Some(files) = &self.files else { return Ok(urls) };
        let ids: Vec<Uuid> = ids.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
        for chunk in ids.chunks(IDS_PER_CALL) {
            urls.extend(files.public_files(tenant, chunk).await?);
        }
        Ok(urls)
    }

    /// Những file trong `ids` ai cũng tải được LÚC NÀY, theo điều vừa ghi chứ không theo bản sao có thể trễ: cho câu trả lời quyết định một lần ghi.
    pub(crate) async fn public_now(
        &self,
        tenant: &TenantContext,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<HashSet<Uuid>, Error> {
        let mut public = HashSet::new();
        let Some(files) = &self.files else { return Ok(public) };
        let ids: Vec<Uuid> = ids.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
        for chunk in ids.chunks(IDS_PER_CALL) {
            public.extend(files.public_now(tenant, chunk).await?);
        }
        Ok(public)
    }

    /// Các file mới: có, người gọi được xem (không gắn được file riêng tư của người khác để lộ nó), là ảnh.
    pub(crate) async fn check(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        field: &'static str,
        fresh: &[Uuid],
    ) -> Result<(), Error> {
        if fresh.is_empty() {
            return Ok(());
        }
        let files = self.files.as_ref().ok_or_else(unavailable)?;
        let mut problems = Vec::new();
        for id in fresh {
            match files.find(tenant, principal, *id).await {
                Ok(info) if is_image(&info.content_type) => {}
                Ok(_) => problems.push(FieldError::new(
                    field,
                    "not_image",
                    "must be PNG, JPEG, GIF, WebP or AVIF images",
                )),
                Err(error) if error.code() == FILE_NOT_FOUND => problems.push(missing(field)),
                Err(error) => return Err(error),
            }
        }
        fail_if(problems)
    }

    /// Gắn các file mới vào bản ghi `record`.
    pub(crate) async fn attach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        field: &'static str,
        fresh: &[Uuid],
    ) -> Result<(), Error> {
        if fresh.is_empty() {
            return Ok(());
        }
        let attachments = self.attachments.as_ref().ok_or_else(unavailable)?;
        for id in fresh {
            match attachments.attach(tenant, principal, record, *id).await {
                Ok(_) => {}
                Err(error) if error.code() == FILE_NOT_FOUND => {
                    return Err(Error::validation(vec![missing(field)]));
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Gắn file riêng tư `file` vào bản ghi `record` rồi khoá: từ đây không ai công khai, chia sẻ hay xoá nó được, tới khi bản ghi thả nó ra.
    /// File đang có link chia sẻ thì đóng link và từ chối (gửi lại thì nhận): bên gọi phải thả file ra khi lỗi.
    pub(crate) async fn lock_away(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        file: Uuid,
    ) -> Result<(), Error> {
        let closer = self.closer.as_ref().ok_or_else(unavailable)?;
        self.attach(tenant, principal, record, "file_id", &[file]).await?;
        // Nêu đích danh: `Which::All` để yên file mà bản ghi khác còn giữ mở.
        let only = [file];
        let done = closer.hide(tenant, actor_of(principal), record, Which::Only(&only)).await?;
        if !done.still_public.is_empty() || !done.not_attached.is_empty() {
            return Err(Error::internal("a private file could not be locked away"));
        }
        // Không ai xoá được nữa, kể cả người tải lên và `files.manage`, tới khi bản ghi thả file ra (`withdraw`, `detach`).
        let kept = closer.keep(tenant, actor_of(principal), record, Which::Only(&only)).await?;
        if !kept.in_trash.is_empty() {
            return Err(Error::validation(vec![missing("file_id")]));
        }
        if kept.kept.is_empty() {
            return Err(Error::internal("a private file could not be kept from deletion"));
        }
        // Đang có link chia sẻ, hay vừa được công khai sau khi bên gọi kiểm: ai cũng có thể đã tải. Link đã đóng nên gửi lại là được.
        if !done.stopped.is_empty() {
            return Err(Error::validation(vec![FieldError::new(
                "file_id",
                "was_shared",
                "was open to anyone with a link, so it may have been downloaded; the link is closed now. Send it again to use it all the same",
            )]));
        }
        Ok(())
    }

    /// Gỡ các file gắn vào `record` mà nó không còn dùng. `used` trả `None`: bản ghi đã xoá, gỡ hết và các file đó thôi công khai. Đọc
    /// liên kết TRƯỚC, ảnh đang dùng SAU (`used` là future: chưa chạy cho tới `.await`): lệnh khác gắn rồi ghi xong giữa hai lần đọc
    /// thì thấy ảnh đó đang dùng.
    pub(crate) async fn reconcile(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        used: impl Future<Output = Result<Option<HashSet<Uuid>>, Error>> + Send,
    ) -> Result<(), Error> {
        let Some(attachments) = self.attachments.as_deref() else { return Ok(()) };
        let linked = linked(attachments, tenant, record).await?;
        if linked.is_empty() {
            return Ok(());
        }
        let used = used.await?;
        if used.is_none()
            && let Some(files) = &self.closer
        {
            files.withdraw(tenant, actor_of(principal), record, Which::All).await?;
            return Ok(());
        }
        let used = used.unwrap_or_default();
        for id in linked.into_iter().filter(|id| !used.contains(id)) {
            attachments.detach(tenant, principal, record, id).await?;
        }
        Ok(())
    }

    /// Như [`reconcile`](Self::reconcile) cho sản phẩm (trong thùng rác thì vẫn giữ ảnh).
    async fn reconcile_product(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        product_id: Uuid,
    ) -> Result<(), Error> {
        let used = async {
            let read = tenant.db().read_latest();
            let find = read.find::<Product>().with_deleted().filter(Product::ID.eq(product_id));
            if find.count().await? == 0 {
                return Ok(None);
            }
            closing::product_pictures(tenant, product_id).await.map(Some)
        };
        let record = RecordKey::new(PRODUCT_KIND, product_id)?;
        self.reconcile(tenant, principal, &record, used).await
    }
}

impl ProductService {
    /// Đặt ảnh của sản phẩm (thay cả danh sách, theo thứ tự; ảnh đầu là ảnh đại diện).
    pub(crate) async fn put_images(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        file_ids: Vec<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<ProductFull, Error> {
        let mut problems = Vec::new();
        check::ids("file_ids", &file_ids, IMAGES_MAX, &mut problems);
        fail_if(problems)?;
        // Kiểm quyền trước khi chạm `files`; `edit` kiểm lại trong transaction.
        let read = tenant.db().read_latest();
        let found = read.find::<Product>().filter(Product::ID.eq(id)).one().await?;
        let product = found.ok_or_else(|| not_found(id))?;
        ai_label::early_write(&read, principal, &product, || not_found(id)).await?;
        let current = read.find::<ProductImage>().filter(ProductImage::PRODUCT_ID.eq(id));
        let current: HashSet<Uuid> =
            current.all().await?.into_iter().map(|row| row.file_id).collect();
        let fresh: Vec<Uuid> =
            file_ids.iter().copied().filter(|file| !current.contains(file)).collect();
        let record = RecordKey::new(PRODUCT_KIND, id)?;
        self.images.check(tenant, principal, "file_ids", &fresh).await?;
        self.images.attach(tenant, principal, &record, "file_ids", &fresh).await?;
        let edited = self.edit(tenant, principal, id, Edit::Images(file_ids), expected).await;
        // Lần đối chiếu của một lệnh khác chạy xen giữa có thể vừa gỡ file mới: gắn lại. Lỗi ở đây chỉ ghi log, lệnh đã xong.
        let settled = async {
            if edited.is_ok() {
                self.images.attach(tenant, principal, &record, "file_ids", &fresh).await?;
            }
            self.images.reconcile_product(tenant, principal, id).await?;
            // Trong lúc gắn, sản phẩm có thể vừa bị đưa khỏi website mà lần đóng của lệnh đó đã chạy xong.
            self.images.close_if_closed(tenant, principal, id).await
        };
        if let Err(error) = settled.await {
            tracing::warn!(product_id = %id, %error, "catalog: settling the pictures of a product failed");
        }
        edited
    }
}

/// Event của chính module: gỡ file không còn dùng.
#[autoxide_kernel::async_trait]
impl EventHandler for ProductImages {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(product) = product_of(event) else { return Ok(()) };
        self.reconcile_product(&event.tenant, &doer(&event.actor, event.tenant.id()), product).await
    }
}

/// Người làm, như nhật ký của `files` ghi.
fn actor_of(principal: &Principal) -> Actor {
    if principal.user_id().is_nil() { Actor::system() } else { Actor::from(principal) }
}

/// Event mà [`ProductImages`] nghe.
pub(crate) const WATCHED: [&str; 2] = [ProductUpdated::NAME, ProductPurged::NAME];

pub(crate) async fn linked(
    attachments: &dyn Attachments,
    tenant: &TenantContext,
    record: &RecordKey,
) -> Result<Vec<Uuid>, Error> {
    let mut linked: Vec<Uuid> = Vec::new();
    let mut page = PageRequest::first(PAGE, Order::Asc);
    loop {
        let found = attachments.list(tenant, record, &page).await?;
        let full = found.data.len() >= PAGE as usize;
        linked.extend(found.data.into_iter().map(|file| file.id));
        match linked.last() {
            Some(last) if full => page = PageRequest::first(PAGE, Order::Asc).after(*last),
            _ => return Ok(linked),
        }
    }
}

fn is_image(content_type: &str) -> bool {
    let essence = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    IMAGE_TYPES.contains(&essence.as_str())
}

pub(crate) fn missing(field: &'static str) -> FieldError {
    FieldError::new(field, "not_found", "must be ids of files you may see")
}

pub(crate) fn unavailable() -> Error {
    Error::new(
        ErrorKind::Unavailable,
        "catalog.files_unavailable",
        "Pictures cannot be set: the file service is not running.",
    )
}
