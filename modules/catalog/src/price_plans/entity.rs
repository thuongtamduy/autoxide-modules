//! Bảng của giá nâng cao.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Chưa ghi sổ lúc bắt đầu.
pub(crate) const WAITING: &str = "waiting";
/// Đã ghi sổ lúc bắt đầu, chờ kết thúc.
pub(crate) const RUNNING: &str = "running";
/// Ghi sổ xong mọi việc: hết hạn, bị dừng, bị giá mới thay, hay đã thành giá niêm yết.
pub(crate) const DONE: &str = "done";
/// Bỏ trước khi bắt đầu: chưa từng áp dụng.
pub(crate) const CANCELLED: &str = "cancelled";

/// Một giá đặt riêng: cho một biến thể, tại một nút (và các nút dưới), cho mọi người mua hay một bảng giá, từ một lúc.
///
/// Giá có hiệu lực theo `starts_at` / `ends_at` so với lúc hỏi. `state` và `due_at` chỉ nói SỔ đã ghi tới đâu, không quyết giá
/// (trừ `cancelled`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_price_plan", scope = tenant)]
pub(crate) struct PricePlan {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút áp dụng: nút của sản phẩm hay nút dưới nó.
    pub org_id: Uuid,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub currency: String,
    /// `None`: mọi người mua.
    pub price_list_id: Option<Uuid>,
    /// Có hẹn kết thúc từ đầu. Giá lâu dài cũng có `ends_at` khi nó bị thay hay bị dừng.
    pub temporary: bool,
    pub amount_minor: i64,
    pub tax_included: bool,
    pub starts_at: Timestamp,
    /// Tới trước lúc này.
    pub ends_at: Option<Timestamp>,
    pub state: String,
    /// Lúc phải ghi sổ lần tới; `None`: không còn gì phải ghi.
    pub due_at: Option<Timestamp>,
    /// Giá áp dụng tại nút ngay trước khi giá tạm thời này bắt đầu, chốt lúc ghi sổ. Để làm giá gạch.
    pub before_minor: Option<i64>,
    /// Lệnh đã đặt nó: các giá đặt cùng một lần có cùng mã.
    pub batch_id: Uuid,
    pub created_at: Timestamp,
}

/// Bảng giá theo nhóm khách. Module khác (khách hàng, đơn hàng) quyết ai được dùng bảng nào.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_price_list", scope = tenant)]
pub(crate) struct PriceList {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Dùng được ở nút này và các nút dưới.
    pub org_id: Uuid,
    pub name: String,
    /// `false`: không ai được giá của bảng.
    pub active: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Loại dòng sổ.
pub(crate) const LIST: &str = "list";
pub(crate) const STANDING: &str = "standing";
pub(crate) const TEMPORARY: &str = "temporary";

/// Một dòng của sổ lịch sử giá: từ `effective_at`, giá loại `kind` tại nút là chừng này. CHỈ THÊM.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_price_history", scope = tenant)]
pub(crate) struct PriceHistory {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub currency: String,
    pub price_list_id: Option<Uuid>,
    /// [`LIST`], [`STANDING`] hay [`TEMPORARY`].
    pub kind: String,
    /// `None`: từ lúc này không còn giá loại đó.
    pub amount_minor: Option<i64>,
    pub tax_included: bool,
    pub effective_at: Timestamp,
    pub plan_id: Option<Uuid>,
    pub batch_id: Option<Uuid>,
    pub recorded_at: Timestamp,
}
