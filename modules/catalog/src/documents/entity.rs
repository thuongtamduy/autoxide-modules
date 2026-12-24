//! Bảng của giấy tờ.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

/// Một giấy tờ: của vài sản phẩm, hay của cả cơ sở kinh doanh ở một nút.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_document", scope = tenant)]
pub(crate) struct Document {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    /// Mã loại giấy: của gói luật, hay cửa hàng tự đặt. Không đổi được.
    pub kind: String,
    pub number: String,
    pub issuer: String,
    /// Cấp cho ai (cơ sở hay người hành nghề); trống: không ghi. Người mua thấy khi loại giấy phải công khai.
    pub holder: String,
    pub issued_on: Option<Date>,
    /// Dùng được tới hết ngày này; `None`: không ghi hạn.
    pub expires_on: Option<Date>,
    /// Dùng cho mọi sản phẩm của nút và các nút dưới. Không đổi được.
    pub whole_unit: bool,
    /// File riêng tư của module `files`. Không bao giờ ra trang công khai.
    pub file_id: Option<Uuid>,
    /// Ghi chú nội bộ. Không bao giờ ra trang công khai.
    pub note: String,
    /// Lúc một NGƯỜI xác nhận; chưa xác nhận thì không tính.
    pub confirmed_at: Option<Timestamp>,
    /// Thôi dùng từ ngày này. Giấy đã xác nhận không xoá: phải giữ để đối chiếu.
    pub withdrawn_on: Option<Date>,
    pub created_at: Timestamp,
    /// Cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

impl Document {
    /// Dùng được vào ngày `day`.
    pub(crate) fn valid_on(&self, day: Date) -> bool {
        self.confirmed_at.is_some()
            && self.withdrawn_on.is_none_or(|gone| day < gone)
            && self.issued_on.is_none_or(|issued| issued <= day)
            && self.expires_on.is_none_or(|last| day <= last)
    }

    /// Đang dùng được vào `day` thì ngày cuối cùng còn dùng được; `None`: không có hạn.
    pub(crate) fn last_day(&self) -> Option<Date> {
        let withdrawn = self.withdrawn_on.and_then(Date::pred);
        match (self.expires_on, withdrawn) {
            (Some(expires), Some(withdrawn)) => Some(expires.min(withdrawn)),
            (one, other) => one.or(other),
        }
    }
}

/// Giấy tờ dùng cho sản phẩm nào.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_document_product", scope = tenant)]
pub(crate) struct DocumentProduct {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub document_id: Uuid,
    pub product_id: Uuid,
}
