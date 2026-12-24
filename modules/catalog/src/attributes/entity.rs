//! Bảng của thuộc tính. Cùng luật với `crate::entity`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Định nghĩa một thuộc tính. Sản phẩm ở nút X dùng thuộc tính của X hay nút trên, như danh mục.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_attribute", scope = tenant)]
pub(crate) struct Attribute {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    /// Khoá ổn định, không đổi được. Tuỳ chọn của sản phẩm cùng mã thì lọc chung với thuộc tính này.
    pub code: String,
    /// `text`, `number`, `boolean`, `date`, `choice` hay `choices`. Không đổi được.
    pub kind: String,
    /// Tên theo ngôn ngữ, JSON `{"vi": "Chất liệu"}`.
    pub names: String,
    /// Đơn vị theo ngôn ngữ (chỉ kiểu số), JSON; `{}` khi không có.
    pub units: String,
    /// Các lựa chọn theo thứ tự hiển thị, JSON `[{"code": …, "names": {…}}]`; `[]` với kiểu khác. Luôn đọc / ghi nguyên khối.
    pub choices: String,
    /// Website lọc được theo thuộc tính này.
    pub filterable: bool,
    /// Website hiện thuộc tính này ở trang sản phẩm.
    pub visible: bool,
    /// Thứ tự hiển thị, nhỏ trước; bằng nhau thì theo thứ tự tạo.
    pub sort_order: i32,
    pub created_at: Timestamp,
    /// Cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

/// Giá trị một thuộc tính của sản phẩm hay của một biến thể.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_attribute_value", scope = tenant)]
pub(crate) struct AttributeValue {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    /// ID của chính sản phẩm, hay của biến thể mang giá trị riêng. Không dùng cột cho phép NULL: index duy nhất của cả hai database
    /// coi hai NULL là khác nhau.
    pub owner_id: Uuid,
    pub attribute_id: Uuid,
    /// Mã và kiểu của thuộc tính, chép lại (chúng không đổi được): giá trị vẫn đọc và vào chỉ mục lọc được khi định nghĩa ở lại khách cũ
    /// sau một lượt tách.
    pub code: String,
    pub kind: String,
    /// JSON theo kiểu của thuộc tính (`values.rs`).
    pub value: String,
}

/// `Facet::source_id` của dòng đến từ tuỳ chọn của biến thể.
pub(crate) const FROM_OPTION: Uuid = Uuid::nil();

/// Chỉ mục lọc: một dòng cho mỗi giá trị lọc được của mỗi biến thể (`facets.rs`). Dẫn xuất, không ai sửa tay.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_facet", scope = tenant)]
pub(crate) struct Facet {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    /// ID thuộc tính, hay [`FROM_OPTION`]. Hai định nghĩa cùng mã ở hai nút là hai thứ: một cái có thể là nội bộ, hay khác kiểu.
    pub source_id: Uuid,
    /// Mã thuộc tính hay mã tuỳ chọn.
    pub code: String,
    /// Mã lựa chọn, `true` / `false`, hay số ở dạng so sánh được (`values::Decimal::key`).
    pub value: String,
}
