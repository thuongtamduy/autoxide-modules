//! Bảng của combo. Cùng luật với `crate::entity`.

use autoxide_kernel::db::{Record, TenantKey};
use uuid::Uuid;

/// Một thành phần của một biến thể combo.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_bundle_item", scope = tenant)]
pub(crate) struct BundleItem {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Sản phẩm combo.
    pub product_id: Uuid,
    /// Biến thể của combo.
    pub variant_id: Uuid,
    /// Biến thể của sản phẩm khác nằm trong nó. Có thể trỏ tới thứ không còn: khi đó combo không bán được.
    pub component_id: Uuid,
    pub quantity: i32,
    pub sort_order: i32,
}
