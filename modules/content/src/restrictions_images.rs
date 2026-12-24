//! Ảnh của mục bị ẩn vì lý do pháp lý: đóng khi ẩn, mở lại đúng ảnh của bản đã sửa khi gỡ ẩn kèm đăng (`closing.rs`). Luật ẩn / gỡ ở
//! `restrictions.rs`.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::images::{self, CheckedImages, Images};
use crate::permissions::{CONTENT_PUBLISH, CONTENT_RESTRICTIONS_LIFT};
use crate::publish::Action;
use crate::restrictions::{Restriction, lock_entry, restriction_not_found};
use crate::scope;
use crate::service::EntryService;

impl EntryService {
    /// Mục `entry_id` vừa bị ẩn: đóng ảnh của nó. Trả ảnh nào trong `image_ids` (của bản đang đăng, thân bài `body`) vẫn mở được:
    /// bản ghi khác còn dùng, hay không gắn được vào mục — `content.restrictions.manage` không cho quyền gì trên file của người khác.
    pub(crate) async fn close_images(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        body: Option<&str>,
        image_ids: Vec<Uuid>,
    ) -> Vec<(Uuid, String)> {
        let mut stopped = Vec::new();
        if let Some(body) = body {
            // Chỉ đóng được ảnh đã gắn: thử gắn nốt ảnh mà người viết, người đăng không gắn được.
            stopped = self.held().hold_body(tenant, principal, entry_id, body, None).await;
        }
        let actor = Actor::from(principal);
        stopped.extend(self.held().closer().settle_now(tenant, actor, entry_id).await);
        let images = images::public_images(self.files(), tenant, image_ids).await;
        let images = images.unwrap_or_else(|error| {
            tracing::warn!(entry_id = %entry_id, %error, "images of a restricted entry that are still public not read");
            Images::new()
        });
        // `files` có thể trả lời từ bản sao trễ: ảnh vừa đóng thì không kể.
        let mut open: Vec<(Uuid, String)> = images
            .into_iter()
            .filter(|(id, _)| !stopped.contains(id))
            .map(|(id, image)| (id, image.url))
            .collect();
        open.sort_unstable();
        open
    }

    /// Ảnh của bản nháp để đăng nó cùng lúc với gỡ lệnh ẩn `found`. Chỉ mở ảnh khi việc đó sẽ được phép: người gọi có đủ quyền và
    /// không còn lệnh ẩn nào khác. Không thì để [`lift_in`](Self::lift_in) tự báo lỗi của nó.
    pub(crate) async fn images_to_lift(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        found: &Restriction,
    ) -> Result<CheckedImages, Error> {
        let images = self.images_for(tenant, found.entry_id, Action::Publish).await?;
        if images.hidden().is_empty() {
            return Ok(images);
        }
        let hidden = || restriction_not_found(found.id);
        let transaction = tenant.db().begin_write().await?;
        let entry = lock_entry(&transaction, found.entry_id).await?;
        let org = entry.map_or(found.org_id, |entry| entry.org_id);
        let lift = &CONTENT_RESTRICTIONS_LIFT;
        let allowed = scope::duty(principal, &transaction, lift, org, hidden).await.is_ok()
            && scope::write(principal, &transaction, &CONTENT_PUBLISH, org, hidden).await.is_ok();
        let active: Vec<(Uuid,)> = transaction
            .find::<Restriction>()
            .filter(Restriction::ENTRY_ID.eq(found.entry_id))
            .filter(Restriction::LIFTED_AT.is_null())
            .select((Restriction::ID,))
            .all()
            .await?;
        transaction.rollback().await?;
        if allowed && active == [(found.id,)] {
            return self.open_images(tenant, principal, found.entry_id, images).await;
        }
        Ok(images)
    }
}
