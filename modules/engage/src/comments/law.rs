//! Con số luật đặt cho bình luận, gom ở MỘT chỗ kèm căn cứ và ngày hiệu lực: luật đổi thì chỉ sửa ở đây
//! (`docs/DECISIONS.md`, mục `engage`, bảng "Bình luận công khai").

use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration, Timestamp};

/// Cơ quan có thẩm quyền yêu cầu gỡ: 24 giờ (Luật 116/2025/QH15 Điều 25 khoản 2 điểm b, từ 01/7/2026; NĐ 333/2026 Điều 16
/// khoản 4 điểm b, từ 19/8/2026).
const AUTHORITY: Duration = Duration::from_hours(24);
/// Yêu cầu khẩn cấp (đe doạ an ninh quốc gia): 06 giờ (cùng căn cứ).
const AUTHORITY_URGENT: Duration = Duration::from_hours(6);
/// Tự phát hiện: 24 giờ (NĐ 147/2024 Điều 35, từ 25/12/2024).
const SELF_FOUND: Duration = Duration::from_hours(24);
/// Người dùng báo: 48 giờ (NĐ 147/2024 Điều 35).
const USER_REPORT: Duration = Duration::from_hours(48);

/// Nguồn của một việc: ai cho biết bình luận vi phạm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    User,
    Authority { urgent: bool },
    SelfFound,
}

impl Source {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Source::User => "user",
            Source::Authority { .. } => "authority",
            Source::SelfFound => "self_found",
        }
    }

    pub(crate) fn urgent(self) -> bool {
        matches!(self, Source::Authority { urgent: true })
    }

    /// Hạn xử lý, tính từ lúc nhận.
    pub(crate) fn due_at(self, received_at: Timestamp) -> Result<Timestamp, Error> {
        let time = match self {
            Source::User => USER_REPORT,
            Source::Authority { urgent: true } => AUTHORITY_URGENT,
            Source::Authority { urgent: false } => AUTHORITY,
            Source::SelfFound => SELF_FOUND,
        };
        after(received_at, time)
    }
}

/// Giữ bản gốc đã gỡ và nhật ký xử lý 24 tháng (NĐ 333/2026 Điều 16 khoản 6: 12 tháng; NĐ 147/2024 Điều 27 khoản 2 điểm b:
/// mạng xã hội 02 năm).
const KEPT_MONTHS: i32 = 24;

/// Hết hạn giữ của thứ xử lý lúc `at`.
pub(crate) fn kept_until(at: Timestamp) -> Result<Timestamp, Error> {
    at.checked_add_months(KEPT_MONTHS).ok_or_else(out_of_range)
}

/// Thứ xử lý trước mốc này đã hết hạn giữ.
pub(crate) fn kept_since(now: Timestamp) -> Result<Timestamp, Error> {
    now.checked_add_months(-KEPT_MONTHS).ok_or_else(out_of_range)
}

/// Bình luận bị từ chối / spam (không phải vi phạm pháp luật): không có luật bắt giữ, xoá sau 90 ngày — đủ để người viết
/// khiếu nại (Luật 91/2025/QH15 Điều 3: chỉ lưu trong thời gian phù hợp).
pub(crate) const REFUSED_DAYS: i64 = 90;
/// Bình luận của bài đã xoá: 30 ngày, phòng xoá bài nhầm.
pub(crate) const ENTRY_DELETED_DAYS: i64 = 30;

/// Ngưỡng vi phạm của một tài khoản (NĐ 333/2026 Điều 16 khoản 4 điểm d, đ, từ 19/8/2026): đủ `times` lần trong `days`
/// ngày thì đề nghị khoá tạm tối đa `block_days` ngày.
pub(crate) struct Threshold {
    pub times: i64,
    pub days: i64,
    pub block_days: i64,
}

/// Ngưỡng nặng trước.
pub(crate) const THRESHOLDS: [Threshold; 2] = [
    Threshold { times: 10, days: 90, block_days: 180 },
    Threshold { times: 3, days: 30, block_days: 60 },
];
/// Đã khoá tạm từ chừng này lần theo yêu cầu cơ quan mà còn vi phạm: đề nghị khoá vô thời hạn (điểm e).
pub(crate) const AUTHORITY_BLOCKS: i64 = 3;
/// Khoá tạm dài nhất.
pub(crate) const BLOCK_DAYS_MAX: i64 = 180;

pub(crate) fn after(at: Timestamp, time: Duration) -> Result<Timestamp, Error> {
    at.checked_add(time).ok_or_else(out_of_range)
}

pub(crate) fn before(at: Timestamp, time: Duration) -> Result<Timestamp, Error> {
    at.checked_sub(time).ok_or_else(out_of_range)
}

fn out_of_range() -> Error {
    Error::internal("a comment deadline is out of range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn han_xu_ly_theo_nguon() {
        let at = Timestamp::from_utc(2026, 12, 22, 8, 0, 0).unwrap();
        let hours = |source: Source| source.due_at(at).unwrap().since(at).as_hours();
        assert_eq!(hours(Source::Authority { urgent: true }), 6);
        assert_eq!(hours(Source::Authority { urgent: false }), 24);
        assert_eq!(hours(Source::SelfFound), 24);
        assert_eq!(hours(Source::User), 48);
        assert_eq!(kept_until(at).unwrap(), Timestamp::from_utc(2028, 12, 22, 8, 0, 0).unwrap());
        assert_eq!(kept_since(kept_until(at).unwrap()).unwrap(), at);
    }
}
