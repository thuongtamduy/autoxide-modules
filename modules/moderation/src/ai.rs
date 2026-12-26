//! Quét bằng AI: bằng khoá của chính cửa hàng, tắt sẵn. Không bật thì module chạy đúng như chỉ có từ khoá.
//!
//! - `settings.rs`: cài đặt của khách, khoá bí mật, trần mỗi ngày, ngừng khi khoá sai hay hết tiền.
//! - `scan.rs`: hàng chờ và job gọi AI cho nội dung công khai vừa đổi, hay đã có từ trước.
//! - `prompt.rs`: gửi gì, đọc câu trả lời thế nào; `provider.rs`: gọi nhà cung cấp.
//! - `advise.rs`: gợi ý cho chữ đang gõ, chưa lưu.
//! - `alert.rs`: báo khi phải ngừng, và khai nhà cung cấp là bên xử lý dữ liệu.
//!
//! **AI lỗi thì không ai bị ảnh hưởng:** trừ gợi ý (có hạn 8 giây và luôn trả lời), không lời gọi nào nằm trong một lần lưu, một lần giao event hay một transaction. Từ khoá luôn quét trước và
//! không đợi AI.

pub(crate) mod advise;
pub(crate) mod alert;
pub(crate) mod http;
pub(crate) mod notice;
pub(crate) mod prompt;
pub(crate) mod provider;
pub(crate) mod scan;
pub(crate) mod settings;
pub(crate) mod tools;

use std::sync::Arc;

use autoxide_files::api::{Attachments, Files};
use autoxide_kernel::secret::SecretKey;

use self::provider::Provider;

/// Thứ phần AI cần từ bên ngoài module.
pub(crate) struct Ai {
    pub provider: Arc<dyn Provider>,
    pub secrets: SecretKey,
    /// `files` thiếu (chương trình rút gọn): chỉ quét chữ.
    pub files: Option<Arc<dyn Attachments>>,
    /// Nói file nào đang công khai. Thiếu: không ảnh nào được gửi.
    pub shown: Option<Arc<dyn Files>>,
}
