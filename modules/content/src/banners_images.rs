//! Ảnh của banner (ảnh chính và ảnh màn nhỏ): gắn / gỡ file của module `files` (core) theo banner, bằng `record_images.rs`.
//! Luật ghi banner ở `banners.rs`.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, Event as _, EventHandler};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::banners::{Banner, BannerService};
use crate::banners_events::{BannerDeleted, BannerUpdated};
use crate::record_images::{FieldImage, Used};

/// Loại trong khoá liên kết file: `content.banner:<id banner>`.
pub(crate) const RECORD_KIND: &str = "content.banner";

impl BannerService {
    /// Sau lệnh ghi (thành công hay hỏng) có đổi tập ảnh: gắn lại ảnh mới, gỡ ảnh không còn dùng.
    pub(crate) async fn settle_images(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        fresh: &[FieldImage],
        written: bool,
    ) {
        let used = images_of(tenant, id);
        self.images.settle(tenant, principal, id, fresh, written, used).await;
    }

    /// Gỡ liên kết các file gắn vào banner mà banner không còn trỏ tới (banner đã xoá: gỡ hết và đóng chúng).
    pub(crate) async fn reconcile(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        self.images.reconcile(tenant, principal, id, images_of(tenant, id)).await
    }
}

/// Ảnh banner `id` đang dùng (ảnh chính, ảnh màn nhỏ). `read_latest`: vừa ghi xong thì phải thấy bản mới nhất.
async fn images_of(tenant: &TenantContext, id: Uuid) -> Result<Used, Error> {
    let read = tenant.db().read_latest();
    let banner = read.find::<Banner>().filter(Banner::ID.eq(id)).one().await?;
    Ok(banner.map(|banner| banner.images().collect()))
}

/// Event sửa / xoá banner của chính module: đối chiếu liên kết file của banner. Lệnh ghi đã đối chiếu ngay sau khi
/// xong; event là lần chạy lại chắc chắn (handler lỗi thì event được gửi lại), nên liên kết thừa không ở lại mãi khi
/// `files` lỗi thoáng qua.
#[autoxide_kernel::async_trait]
impl EventHandler for BannerService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(banner_id) = event
            .subject
            .as_deref()
            .and_then(|subject| subject.strip_prefix("content.banner:"))
            .and_then(|id| Uuid::try_parse(id).ok())
        else {
            return Ok(());
        };
        self.reconcile(
            &event.tenant,
            &modules_common::caller::doer(&event.actor, event.tenant.id()),
            banner_id,
        )
        .await
    }
}

/// Event mà [`BannerService`] nghe để đối chiếu liên kết file.
pub(crate) fn watched_events() -> [&'static str; 2] {
    [BannerUpdated::NAME, BannerDeleted::NAME]
}
