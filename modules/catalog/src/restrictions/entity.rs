//! Sổ lệnh ẩn vì lý do pháp lý.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Loại thứ bị ẩn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum TargetKind {
    Product,
    Category,
}

impl TargetKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            TargetKind::Product => "product",
            TargetKind::Category => "category",
        }
    }
}

/// Một lệnh ẩn. Một thứ mang được nhiều lệnh: còn một lệnh chưa gỡ ở nơi nào thì nơi đó còn ẩn.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_restriction", scope = tenant)]
pub(crate) struct Restriction {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Ẩn ở nút này và các nút dưới nó.
    pub org_id: Uuid,
    /// `org_id` là nút của chính thứ bị ẩn: ẩn ở mọi website. Ghi riêng vì bản chép của một danh mục dùng chung (tách khách) đổi nút.
    pub whole: bool,
    /// Nút của thứ bị ẩn, như `relocation::rehome` biết lần cuối. Sản phẩm, danh mục không đổi nút, nên nó khác nút hiện tại của thứ đó chỉ
    /// khi dòng này vừa được chép sang khách khác hay vừa gộp về.
    pub target_org_id: Uuid,
    /// Lệnh gốc: chính nó, hay lệnh mà dòng này được chép từ đó khi tách khách.
    pub origin_id: Uuid,
    pub target_kind: String,
    pub target_id: Uuid,
    pub source: String,
    pub urgent: bool,
    pub reason: String,
    pub basis: String,
    pub authority: Option<String>,
    pub channel: Option<String>,
    pub reference: Option<String>,
    pub note: Option<String>,
    pub received_at: Timestamp,
    pub due_at: Timestamp,
    /// Ai ẩn / gỡ ẩn: giữ ID cả khi tài khoản đã xoá, tới hết hạn giữ sổ (luật bắt lưu người xử lý).
    pub restricted_by: Uuid,
    pub restricted_by_kind: String,
    pub created_at: Timestamp,
    pub name: String,
    /// Slug theo ngôn ngữ lúc bị ẩn, JSON; `{}`: lúc đó nó chưa công khai.
    pub slugs: String,
    pub lifted_at: Option<Timestamp>,
    pub lifted_by: Option<Uuid>,
    pub lifted_by_kind: Option<String>,
    pub lift_reason: Option<String>,
    /// Căn cứ được hiện lại; luôn có khi lệnh ẩn theo yêu cầu của cơ quan.
    pub lift_basis: Option<String>,
    /// Nguyên văn đã bị xoá sớm theo yêu cầu: lúc nào, ai, vì sao.
    pub content_erased_at: Option<Timestamp>,
    pub content_erased_by: Option<Uuid>,
    pub content_erased_by_kind: Option<String>,
    pub erase_reason: Option<String>,
}

/// Cùng bảng, chỉ cột nguyên văn: danh sách không kéo nó lên.
#[derive(Record, Clone, Debug)]
#[record(table = "catalog_restriction", scope = tenant)]
pub(crate) struct RestrictionContent {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub content: Option<String>,
}
