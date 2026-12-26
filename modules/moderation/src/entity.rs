//! Bảng `moderation_…`. Riêng của module. KHÔNG bảng nào giữ chữ của dữ liệu gốc: chỉ ID, nút và dấu băm; tên, đoạn trích đọc lại từ
//! nguồn mỗi lần hiện (`items.rs`), nên gốc bị xoá thì ở đây không còn gì để lộ.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Trạng thái của một mục cần xem lại.
pub(crate) mod status {
    pub(crate) const OPEN: &str = "open";
    /// Một người đã xem và nói không sao.
    pub(crate) const DISMISSED: &str = "dismissed";
}

/// Một bản ghi của module khác đang có chỗ khớp. Hết chỗ khớp thì dòng bị xoá.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "moderation_item", scope = tenant)]
pub(crate) struct Item {
    /// Suy ra từ (loại, bản ghi) (`ids.rs`): bản ghi được chép khi tách khách thì mục ở hai bên cùng ID, nên gộp lại không xung đột.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của bản ghi gốc lúc quét.
    pub org_id: Uuid,
    /// `Kind::key`, vd `catalog.product`.
    pub kind: String,
    pub record_id: Uuid,
    pub status: String,
    /// Dấu băm của từng chỗ khớp (trường, ngôn ngữ, từ khoá, cả dòng chữ), JSON, đã sắp. Của mục đã nói không sao thì là những chỗ đã được
    /// bỏ qua: chỗ khớp nào không nằm trong đó thì mở lại.
    pub marks: String,
    /// Lần mở gần nhất (lần đầu, hay mở lại vì có chỗ khớp mới): thứ tự của danh sách.
    pub opened_at: Timestamp,
    /// Đổi mỗi lần mục đổi; cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

/// Từ khoá của cửa hàng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "moderation_keyword", scope = tenant)]
pub(crate) struct KeywordRow {
    /// Suy ra từ `phrase_key` (`ids.rs`).
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Như người ta gõ.
    pub phrase: String,
    /// `matcher::key`: duy nhất trong khách.
    pub phrase_key: String,
    pub group_code: Option<String>,
    pub match_accents: bool,
    /// Cụm loại trừ, JSON.
    pub except_phrases: String,
    pub enabled: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một từ hay một nhóm của bộ mặc định mà cửa hàng đã TẮT. Bật lại là xoá dòng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "moderation_switch", scope = tenant)]
pub(crate) struct SwitchedOff {
    /// Suy ra từ `code`.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub code: String,
    pub created_at: Timestamp,
}

/// Một dòng mỗi khách. Cũng là khoá giữ cho mỗi lúc chỉ một lượt quét lại được lập.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "moderation_state", scope = tenant)]
pub(crate) struct State {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Tăng mỗi lần từ khoá của cửa hàng đổi.
    pub revision: i64,
    /// Bộ mặc định mà lượt quét lại gần nhất đã dùng; khác bộ của chương trình thì quét lại.
    pub pack_version: String,
    /// Lần cuối gửi thông báo.
    pub notified_at: Option<Timestamp>,
    /// Giờ của job thông báo đang chờ; trống: chưa hẹn. Chỉ đọc và đổi khi đang khoá dòng này (`notice.rs`).
    pub notice_at: Option<Timestamp>,
}

/// Một lượt quét lại dữ liệu đã có.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "moderation_rescan", scope = tenant)]
pub(crate) struct Rescan {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// `manual`, `keywords`, `defaults`, `moved`, `missed`, `ai` hay `daily`.
    pub reason: String,
    /// `waiting`, `running`, `done`, `replaced` hay `failed`.
    pub status: String,
    /// Loại đang quét dở; trống: chưa bắt đầu. `items:<loại>`, `ai:<loại>`: đang dọn phần của bản ghi không còn (`rescan.rs`, `Phase`).
    pub kind: String,
    /// Dòng cuối đã xem của phần đó.
    pub after_id: Uuid,
    /// Phần nối tiếp thứ mấy: khoá duy nhất của job.
    pub part: i32,
    /// Đã quét bao nhiêu bản ghi, cho người vận hành (nhật ký). Không trả qua API: đó là tổng số bản ghi của cả khách, kể cả nhánh mà người hỏi
    /// không đọc được.
    pub checked: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// Cài đặt AI của khách: một dòng, chỉ có khi cửa hàng đã đặt. Chỉ thay đổi do NGƯỜI làm mới đổi `updated_at` (phiên bản); số đếm thì không.
///
/// Không `Debug` cho cả dòng: `api_key` đã mã hoá nhưng vẫn không có lý do nào để in ra.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "moderation_ai", scope = tenant)]
pub(crate) struct AiSettings {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Mã trong `ai::provider::VENDORS`.
    pub provider: String,
    /// Như cửa hàng gõ.
    pub model: String,
    /// Khoá của cửa hàng, mã hoá bằng `Sealer` với mục đích `ai::settings::KEY_PURPOSE` và ID dòng này. Không bao giờ ra khỏi `settings.rs`.
    pub api_key: String,
    /// Bốn ký tự cuối của khoá, để người ta nhận ra khoá nào.
    pub key_hint: String,
    pub texts: bool,
    pub pictures: bool,
    /// Số lượt gọi nhiều nhất mỗi ngày.
    pub daily_limit: i32,
    /// Bản lưu ý pháp lý mà người bật đã xác nhận, và lúc nào. Ai xác nhận thì ở nhật ký (event `moderation.ai_changed`).
    pub notice_version: Option<String>,
    pub accepted_at: Option<Timestamp>,
    /// `ai::provider::Halt`: đã ngừng gọi cho tới khi có người sửa.
    pub stopped: Option<String>,
    pub stopped_at: Option<Timestamp>,
    /// Nhà cung cấp bận: không gọi trước giờ này.
    pub paused_until: Option<Timestamp>,
    /// Số lần bận, số câu trả lời hỏng liên tiếp.
    pub busy_count: i32,
    pub broken_count: i32,
    /// Ngày (giờ Việt Nam) mà `used` đếm, dạng `2026-12-24`.
    pub used_on: String,
    pub used: i32,
    /// Giờ của job đang chờ hay đang chạy; trống: chưa hẹn. Chỉ đổi khi đang khoá dòng này (`ai/scan.rs`).
    pub job_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một bản ghi công khai đã hay đang chờ AI xem. Không giữ chữ nào: chỉ dấu băm.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "moderation_ai_check", scope = tenant)]
pub(crate) struct AiCheck {
    /// Suy ra từ (loại, bản ghi), như [`Item::id`].
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của bản ghi gốc: tách khách thì đi theo nó.
    pub org_id: Uuid,
    pub kind: String,
    pub record_id: Uuid,
    /// Dấu băm của phần chữ, phần ảnh AI đã xem lần gần nhất; rỗng: chưa xem gì (hay bản ghi không có phần đó).
    pub text_hash: String,
    pub picture_hash: String,
    /// `ai::prompt::Verdict`, JSON.
    pub verdicts: String,
    /// Giờ được xem; trống: không còn gì phải xem.
    pub due_at: Option<Timestamp>,
    /// Nội dung nào đang chờ xem (dấu băm của cả hai phần, và phần nào đang bật): event lặp lại về cùng nội dung thì không hẹn lại.
    pub queued: String,
    /// Số lần hỏng liên tiếp.
    pub attempts: i32,
    /// Đã thử hết lượt với đúng nội dung này; chờ nó đổi.
    pub failed: bool,
    /// Đổi mỗi lần ghi dòng: bên nào giữ số cũ là đã bị bên khác ghi trước.
    pub stamp: Uuid,
}
