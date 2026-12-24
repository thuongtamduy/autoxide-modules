//! Bỏ menu công khai đang giữ trong bộ nhớ (`public_cache.rs`) khi thứ được trỏ tới đổi: bài đăng / gỡ, chuyên mục đổi tên, hàng đổi giá
//! hay bị ẩn, tiền tố đổi. Event tới lần thứ hai chỉ xoá lần nữa.
//!
//! Một event được giao cho MỘT tiến trình, nên các tiến trình khác vẫn chờ hết hạn (`APP_MENUS_PUBLIC_CACHE_SECONDS`).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};

use crate::public_cache::PublicCache;

/// Event của `content` và của core mà sau đó menu công khai có thể khác. Không có `entry_updated`: lưu bản nháp không đổi gì trên website.
pub(crate) const WATCHED: &[&str] = &[
    "content.entry_published",
    "content.entry_unpublished",
    "content.entry_archived",
    "content.entry_deleted",
    "content.entry_moved",
    "content.entry_transferred",
    "content.entry_restricted",
    "content.entry_restriction_lifted",
    "content.published_paths_changed",
    "content.entry_terms_changed",
    "content.term_updated",
    "content.term_deleted",
    "kernel.setting_changed",
    "kernel.relocation_finished",
];

pub(crate) struct Forget(pub Arc<PublicCache>);

#[autoxide_kernel::async_trait]
impl EventHandler for Forget {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.0.invalidate(event.tenant.id());
        Ok(())
    }
}
