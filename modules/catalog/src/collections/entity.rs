//! Bảng của bộ sưu tập. Cùng luật với `crate::entity`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Bộ sưu tập.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_collection", scope = tenant)]
pub(crate) struct Collection {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    /// Điều kiện, JSON đã kiểm (`rules.rs`). `None`: sản phẩm chọn tay (`CollectionProduct`).
    pub rules: Option<String>,
    /// `false`: ẩn khỏi website.
    pub visible: bool,
    /// Hiện từ lúc này; `None`: từ đầu.
    pub starts_at: Option<Timestamp>,
    /// Thôi hiện từ lúc này; `None`: mãi.
    pub ends_at: Option<Timestamp>,
    /// Thứ tự giữa các bộ, nhỏ trước; bằng nhau thì theo thứ tự tạo.
    pub sort_order: i32,
    pub created_at: Timestamp,
    /// Cũng là phiên bản (`ETag`) của cả khối: chữ, điều kiện, sản phẩm chọn tay.
    pub updated_at: Timestamp,
}

/// Chữ của bộ sưu tập trong một ngôn ngữ, kèm SEO.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_collection_text", scope = tenant)]
pub(crate) struct CollectionText {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub collection_id: Uuid,
    pub locale: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub meta_title: String,
    pub meta_description: String,
    pub noindex: bool,
    /// `none`, `ai_assisted` hay `ai_generated` (`ai_label.rs`).
    pub ai_label: String,
}

/// Sản phẩm chọn tay.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_collection_product", scope = tenant)]
pub(crate) struct CollectionProduct {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub collection_id: Uuid,
    pub product_id: Uuid,
    /// LỚN trước: danh sách công khai mặc định `order=desc` (mới trước) cho mọi bộ, nên thứ tự người bán xếp cũng phải đi theo chiều đó.
    pub priority: i32,
}
