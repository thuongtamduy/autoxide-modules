//! Bảng của bản đã đăng.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Thứ người mua thấy của một sản phẩm hay danh mục, từ `shown_from` tới trước `shown_to`. CHỈ THÊM: sau khi ghi chỉ có ba thay đổi, đều do
/// chương trình — đặt `shown_to` khi có bản sau, bỏ `content` khi hết hạn giữ, xoá hẳn khi hết hạn của dữ liệu nhãn.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_version", scope = tenant)]
pub(crate) struct Version {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của sản phẩm hay danh mục.
    pub org_id: Uuid,
    /// `product` hay `category` (`restrictions::entity::TargetKind`).
    pub target_kind: String,
    pub target_id: Uuid,
    pub shown_from: Timestamp,
    /// `None`: đang công khai.
    pub shown_to: Option<Timestamp>,
    /// Dữ liệu nhãn, JSON (`snapshot::ProductVersionLabel`).
    pub label: String,
    /// Phần còn lại, JSON (`snapshot::ProductVersionContent`); `None`: hết hạn giữ.
    pub content: Option<String>,
}

/// Cùng bảng, không có hai cột JSON, cho danh sách và job dọn. Chỉ đọc.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_version", scope = tenant)]
pub(crate) struct VersionLine {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub target_kind: String,
    pub target_id: Uuid,
    pub shown_from: Timestamp,
    pub shown_to: Option<Timestamp>,
}

/// Tên người (hay cơ sở) đứng tên một giấy tờ, như trang công khai từng hiện. Bản đã đăng chỉ trỏ tới dòng này, nên xoá tên một người theo yêu
/// cầu là xoá ở đúng một chỗ, và không bản cũ nào bị sửa.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_document_holder", scope = tenant)]
pub(crate) struct DocumentHolder {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của giấy tờ.
    pub org_id: Uuid,
    pub document_id: Uuid,
    pub name: String,
    pub erased_at: Option<Timestamp>,
    pub erase_reason: Option<String>,
}
