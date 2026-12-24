//! Bảng của gợi ý mua kèm. Cùng luật với `crate::entity`.

use autoxide_kernel::db::{Record, TenantKey};
use uuid::Uuid;

/// Một sản phẩm được gợi ý cạnh sản phẩm khác.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_related", scope = tenant)]
pub(crate) struct RelatedProduct {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    /// `goes_with` hay `similar`.
    pub kind: String,
    pub related_id: Uuid,
    pub sort_order: i32,
}
