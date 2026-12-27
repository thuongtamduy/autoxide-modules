//! Chương trình khuyến mại: soạn, kiểm, bật, tắt.

pub(crate) mod input;
pub(crate) mod legal;
pub(crate) mod running;
pub(crate) mod service;
pub(crate) mod targets;

use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Program, status};

/// Một thứ chương trình nhắm tới.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Target {
    /// `product`, `variant`, `category` hay `brand`.
    pub kind: String,
    pub id: Uuid,
}

pub(crate) const TARGET_KINDS: &[&str] = &["product", "variant", "category", "brand"];

/// Một bậc số lượng: đúng một trong hai giá trị sau.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TierInput {
    pub from: i64,
    /// Phần vạn.
    pub percent: Option<i32>,
    /// Giá mỗi món.
    pub price_minor: Option<i64>,
}

/// Chương trình đang ở đâu lúc `now`, như người ta nhìn thấy.
pub(crate) fn phase(program: &Program, now: Timestamp) -> &'static str {
    match program.status.as_str() {
        status::DRAFT => "draft",
        status::ENDED => "finished",
        _ if now >= program.ends_at => "finished",
        status::PAUSED => "paused",
        _ if now < program.starts_at => "scheduled",
        _ => "running",
    }
}

/// Đang áp dụng lúc `now`. Giờ bắt đầu thì tính, giờ kết thúc thì không.
pub(crate) fn is_live(program: &Program, now: Timestamp) -> bool {
    phase(program, now) == "running"
}

pub(crate) fn to_json<T: Serialize>(value: &T) -> Result<String, autoxide_kernel::error::Error> {
    serde_json::to_string(value).map_err(autoxide_kernel::error::Error::internal)
}

/// Đọc cột JSON module tự ghi; hỏng là dữ liệu hỏng, không phải lỗi của người gọi.
pub(crate) fn from_json<T: serde::de::DeserializeOwned>(
    raw: &str,
) -> Result<T, autoxide_kernel::error::Error> {
    serde_json::from_str(raw).map_err(autoxide_kernel::error::Error::internal)
}
