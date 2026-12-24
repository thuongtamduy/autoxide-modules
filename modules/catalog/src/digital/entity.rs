//! Bảng `catalog_digital_file`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một phiên bản của một file bán. Không sửa sau khi ghi, trừ hai mốc cuối.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_digital_file", scope = tenant)]
pub(crate) struct DigitalFile {
    /// Cũng là ID của bản ghi `catalog.digital_file` mà file gắn vào; `orders` giữ ID này.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    /// File nào: mọi phiên bản của nó chung ID này (ID của phiên bản đầu).
    pub item_id: Uuid,
    /// 1, 2, 3…
    pub version: i32,
    /// File của module `files`. Không ra khỏi các endpoint cần `catalog.digital.read`.
    pub file_id: Uuid,
    pub name: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub created_at: Timestamp,
    /// Từ lúc này không bán nữa: có bản mới hơn, hay thôi bán file đó.
    pub ended_at: Option<Timestamp>,
    /// Từ lúc này không ai tải được.
    pub recalled_at: Option<Timestamp>,
}
