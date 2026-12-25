//! Bảng `engage_form…`. Riêng của phần form. Các cột JSON lưu dạng chữ: luôn đọc / ghi cả khối, không truy vấn vào trong.

use autoxide_kernel::db::{Record, RecordInfo, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

/// Một form của website, duy nhất theo `key` trong cả khách.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_form", scope = tenant)]
pub(crate) struct FormRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub key: String,
    pub name: String,
    /// `find::search_text` của tên và khoá: ghi cùng câu với `name`.
    pub search_text: String,
    pub status: String,
    pub default_locale: String,
    /// Tăng một mỗi lần thứ người gửi được báo thay đổi (các trường, ngôn ngữ gốc, hạn lưu); khác `updated_at` (phiên bản cho `If-Match`, đổi theo mọi lần sửa).
    pub version: i32,
    pub fields: String,
    pub allowed_origins: String,
    pub notify_emails: String,
    pub success_message: String,
    pub retention_days: i32,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Các trường của một phiên bản form: bài gửi luôn hiện theo phiên bản lúc gửi.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_form_version", scope = tenant)]
pub(crate) struct VersionRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub form_id: Uuid,
    pub version: i32,
    pub default_locale: String,
    pub fields: String,
    pub created_at: Timestamp,
}

/// Một bài người xem gửi.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_form_submission", scope = tenant)]
pub(crate) struct SubmissionRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của form lúc gửi.
    pub org_id: Uuid,
    pub form_id: Uuid,
    pub form_version: i32,
    pub status: String,
    pub spam_reason: Option<String>,
    pub answers: String,
    pub consents: String,
    pub locale: String,
    pub page_url: Option<String>,
    pub submission_key: Option<Uuid>,
    pub content_hash: String,
    /// Tài khoản đang đăng nhập lúc gửi. Chỉ dùng để xuất / xoá theo tài khoản, không trả qua API.
    pub user_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Hạn dài nhất được giữ bài: theo hạn của form lúc gửi, chỉ ngắn đi, không bao giờ dài ra.
    pub kept_until: Timestamp,
    pub expires_at: Timestamp,
}

/// Một email có trong câu trả lời của bài gửi (đã chuẩn hoá): để tìm mọi bài của một người.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_form_submission_email", scope = tenant)]
pub(crate) struct SubmissionEmailRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub form_id: Uuid,
    pub submission_id: Uuid,
    pub email: String,
}

/// Một số điện thoại có trong câu trả lời của bài gửi (dạng quốc tế): như [`SubmissionEmailRow`], cho người chỉ để lại số.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_form_submission_phone", scope = tenant)]
pub(crate) struct SubmissionPhoneRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub form_id: Uuid,
    pub submission_id: Uuid,
    pub phone: String,
}

pub(crate) fn records() -> [RecordInfo; 5] {
    [
        RecordInfo::of::<FormRow>(),
        RecordInfo::of::<VersionRow>(),
        RecordInfo::of::<SubmissionRow>(),
        RecordInfo::of::<SubmissionEmailRow>(),
        RecordInfo::of::<SubmissionPhoneRow>(),
    ]
}

/// Giá trị thành chữ JSON để lưu.
pub(crate) fn to_json<T: Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(Error::internal)
}

/// Đọc cột JSON do chính module ghi: hỏng là lỗi máy chủ, không phải lỗi của người gọi.
pub(crate) fn from_json<T: DeserializeOwned>(raw: &str) -> Result<T, Error> {
    serde_json::from_str(raw).map_err(Error::internal)
}
