//! Bảng của quy tắc bán hàng.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

/// Danh mục thuộc nhóm hàng nào của gói luật. Áp cho cả danh mục con, với sản phẩm của nút `org_id` và các nút dưới.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_category_group", scope = tenant)]
pub(crate) struct CategoryGroup {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub category_id: Uuid,
    /// Mã nhóm trong gói luật.
    pub group_code: String,
    pub created_at: Timestamp,
}

/// Quy tắc cửa hàng tự đặt, luôn THÊM vào quy tắc của gói luật. Không sửa: xoá rồi đặt lại.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_rule", scope = tenant)]
pub(crate) struct Rule {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Áp cho sản phẩm của nút này và các nút dưới.
    pub org_id: Uuid,
    /// `None`: mọi sản phẩm.
    pub category_id: Option<Uuid>,
    /// Loại của `detail`, để lọc.
    pub kind: String,
    /// [`super::pack::Require`] dạng JSON.
    pub detail: String,
    /// Căn cứ hay lý do, để người bị chặn biết vì sao.
    pub reason: String,
    pub effective_from: Date,
    /// Tới hết ngày này.
    pub effective_to: Option<Date>,
    pub created_at: Timestamp,
}
