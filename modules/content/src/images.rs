//! Ảnh công khai của nội dung (C13b). Module chỉ giữ ID file của module `files` (core); ảnh hiện được trên website khi
//! người có quyền đã đánh dấu file là công khai (`PUT /api/v1/files/{id}/public`).
//!
//! - Endpoint công khai đổi ID thành địa chỉ và các cỡ bằng [`public_images`]: hỏi `files` theo lô MỖI LẦN đọc, không lưu gì —
//!   file thôi công khai, vào thùng rác hay bị cách ly vì virus thì địa chỉ biến khỏi câu trả lời ngay; ảnh thu nhỏ dựng xong sau
//!   lúc tải lên thì tự có thêm cỡ.
//! - Đăng bài cần MỌI ảnh của bản nháp (thân bài, ảnh chia sẻ, ảnh đại diện) đang công khai, không thì 409
//!   `content.image_not_public`. Module không tự công khai file: đó là quyền riêng của `files`
//!   (`files.share_permanent`), người đăng bài có thể không có.
//! - Hỏi `files` TRƯỚC transaction đăng ([`CheckedImages::of_draft`]: không giữ khoá trong lúc gọi module khác), so lại
//!   trong transaction ([`CheckedImages::ensure_public`]): ảnh của bản nháp đã đổi so với lúc hỏi thì 412.
//! - Mục đang bị đóng ảnh (lưu trữ, bị ẩn; `closing.rs`) thì ảnh của nó không công khai: lệnh đăng mở chúng ngay trước transaction
//!   ([`CheckedImages::hidden`], [`CheckedImages::opened`]).
//! - Module `files` không chạy: không có địa chỉ nào, và đăng bài không kiểm ảnh (không có ai để hỏi).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use autoxide_files::api::{Files, PublicFile};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::api::PublicImage;
use crate::canonical::Addresses;
use crate::closing::Opened;
use crate::entity::Entry;
use crate::seo;

/// Module `files`, có thể vắng mặt (chương trình rút gọn, test).
pub(crate) type FilesApi = Option<Arc<dyn Files>>;

/// Ảnh công khai theo ID file: địa chỉ, rộng, cao, các cỡ nhỏ hơn; file không công khai thì không có trong đây.
pub(crate) type Images = HashMap<Uuid, PublicFile>;

/// Số ID mỗi lần hỏi: giới hạn của `Files::public_files`, `public_now`.
const IDS_PER_CALL: usize = 200;
/// Số ID ảnh nêu trong lỗi.
const NAMED_MAX: usize = 20;

/// Ảnh công khai trong các file `ids` ở khách `tenant`. Không ID nào thì không hỏi; tối đa hai câu SQL mỗi 200 ID.
pub(crate) async fn public_images(
    files: &FilesApi,
    tenant: &TenantContext,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<Images, Error> {
    let Some(files) = files else { return Ok(Images::new()) };
    // Bỏ ID trùng trước khi chia lô: nhiều bài của một trang thường chung tác giả, chung ảnh.
    let ids: Vec<Uuid> = ids.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
    let mut images = Images::new();
    for chunk in ids.chunks(IDS_PER_CALL) {
        images.extend(files.public_files(tenant, chunk).await?);
    }
    Ok(images)
}

/// Những file trong `ids` ai cũng tải được LÚC NÀY, theo điều vừa ghi chứ không theo bản sao có thể trễ: cho câu trả lời quyết định một lần ghi.
pub(crate) async fn public_now(
    files: &FilesApi,
    tenant: &TenantContext,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashSet<Uuid>, Error> {
    let mut public = HashSet::new();
    let Some(files) = files else { return Ok(public) };
    let ids: Vec<Uuid> = ids.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
    for chunk in ids.chunks(IDS_PER_CALL) {
        public.extend(files.public_now(tenant, chunk).await?);
    }
    Ok(public)
}

/// Địa chỉ của ảnh `id` trong `images`; không có ảnh hay ảnh không công khai: `None`.
pub(crate) fn url_of(images: &Images, id: Option<Uuid>) -> Option<String> {
    images.get(&id?).map(|image| image.url.clone())
}

/// Ảnh `id` kèm các cỡ của nó, cho `srcset`. Cùng lúc có và không có như [`url_of`].
pub(crate) fn image_of(images: &Images, id: Option<Uuid>) -> Option<PublicImage> {
    images.get(&id?).cloned().map(PublicImage::from)
}

/// Những gì lệnh đổi trạng thái phải hỏi TRƯỚC transaction của nó: ảnh của bản nháp (`files`) và địa chỉ các website
/// của khách (cài đặt; `canonical.rs`).
pub(crate) struct CheckedImages {
    images: Asked,
    addresses: Option<Addresses>,
}

/// Ảnh của một bản nháp đã hỏi `files`.
enum Asked {
    /// Không kiểm: việc không phải đăng, hay module `files` không chạy.
    Skipped,
    Files {
        ids: BTreeSet<Uuid>,
        public: HashSet<Uuid>,
        opened: Opened,
    },
}

impl CheckedImages {
    /// Việc không phải đăng: không hỏi gì.
    pub(crate) fn skipped() -> Self {
        CheckedImages { images: Asked::Skipped, addresses: None }
    }

    /// Kèm địa chỉ các website: đăng lại với slug mới thì canonical trỏ chính mục đi theo.
    pub(crate) fn with_addresses(self, addresses: Addresses) -> Self {
        CheckedImages { addresses: Some(addresses), ..self }
    }

    pub(crate) fn addresses(&self) -> Option<&Addresses> {
        self.addresses.as_ref()
    }

    /// Hỏi `files` về ảnh của bản nháp `entry_id`. Không báo ảnh nào thiếu ở đây: người gọi chưa được kiểm quyền trên
    /// mục, nên lỗi để [`ensure_public`](Self::ensure_public) báo sau khi đã kiểm.
    pub(crate) async fn of_draft(
        files: &FilesApi,
        tenant: &TenantContext,
        entry_id: Uuid,
    ) -> Result<Self, Error> {
        if files.is_none() {
            return Ok(CheckedImages::skipped());
        }
        // `read_latest`: dữ liệu dẫn tới một lần ghi.
        let read = tenant.db().read_latest();
        let entry = read.find::<Entry>().filter(Entry::ID.eq(entry_id)).one().await?;
        let mut ids = BTreeSet::new();
        if let Some(entry) = entry {
            ids.extend(crate::body::image_ids(&entry.body));
            ids.extend(seo::draft_latest(tenant, entry_id).await?.files());
        }
        let public = public_now(files, tenant, ids.iter().copied()).await?;
        let images = Asked::Files { ids, public, opened: Opened::default() };
        Ok(CheckedImages { images, addresses: None })
    }

    /// Ảnh của bản nháp không công khai lúc hỏi.
    pub(crate) fn hidden(&self) -> Vec<Uuid> {
        match &self.images {
            Asked::Skipped => Vec::new(),
            Asked::Files { ids, public, .. } => {
                ids.iter().filter(|id| !public.contains(id)).copied().collect()
            }
        }
    }

    /// Các ảnh `now` vừa được mở cho lần đăng này: tính là công khai, không hỏi lại.
    pub(crate) fn with_opened(mut self, now: Opened) -> Self {
        if let Asked::Files { public, opened, .. } = &mut self.images {
            public.extend(&now.files);
            *opened = now;
        }
        self
    }

    pub(crate) fn opened(&self) -> Option<&Opened> {
        match &self.images {
            Asked::Skipped => None,
            Asked::Files { opened, .. } => Some(opened),
        }
    }

    /// Mọi ảnh của bản nháp `entry` (dòng mục đã khoá trong `transaction`) đang công khai; không thì
    /// `content.image_not_public`. Bản nháp có ảnh chưa hỏi (vừa đổi): 412, người gọi đọc lại.
    pub(crate) async fn ensure_public(
        &self,
        transaction: &TenantTx,
        entry: &Entry,
    ) -> Result<(), Error> {
        let Asked::Files { ids, public, .. } = &self.images else { return Ok(()) };
        let mut used: BTreeSet<Uuid> = crate::body::image_ids(&entry.body).into_iter().collect();
        used.extend(seo::draft_in(transaction, entry.id).await?.files());
        if !used.is_subset(ids) {
            return Err(version::changed());
        }
        let hidden: Vec<Uuid> = used.into_iter().filter(|id| !public.contains(id)).collect();
        if hidden.is_empty() { Ok(()) } else { Err(image_not_public(&hidden)) }
    }
}

fn image_not_public(ids: &[Uuid]) -> Error {
    let named: Vec<String> = ids.iter().take(NAMED_MAX).map(Uuid::to_string).collect();
    Error::conflict(
        "content.image_not_public",
        "Readers could not see these images, because their files are not public: {ids}. Make the files public, or take \
         the images out of the draft, then publish.",
    )
    .with_param("ids", named.join(", "))
}
