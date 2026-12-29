//! Con số luật đặt cho việc ẩn nội dung vi phạm, gom ở MỘT chỗ kèm căn cứ và ngày hiệu lực: luật đổi thì chỉ sửa ở đây
//! (`docs/DECISIONS.md`, mục `content`, "Ẩn vì lý do pháp lý").

use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration, Timestamp};

/// Hạn ẩn (giờ) theo nguồn, có ngày hiệu lực: luật đổi thì thêm dòng vào [`DEADLINES`], không sửa dòng cũ — lệnh nhận trước ngày
/// đổi vẫn tính theo luật lúc đó.
struct Deadlines {
    /// Ngày hiệu lực (RFC 3339, giờ Việt Nam).
    from: &'static str,
    authority: i64,
    urgent: i64,
    complaint: i64,
    self_found: i64,
}

/// - `authority`: mọi trang thông tin điện tử (NĐ 147/2024 Điều 24 khoản 4, từ 25/12/2024; với doanh nghiệp cung cấp dịch vụ trên
///   mạng: Luật 116/2025/QH15 Điều 25 khoản 2 điểm b, từ 01/7/2026).
/// - `urgent`: khẩn cấp đe doạ an ninh quốc gia (Luật 116/2025 điều trên; NĐ 333/2026 Điều 16 khoản 4 điểm b). Luật không nói rõ
///   website tự đăng bài có thuộc nhóm này không: áp cho mọi website.
/// - `complaint`, `self_found`: hạn NỘI BỘ. Luật chỉ đặt 48 giờ (mạng xã hội, NĐ 147/2024 Điều 35 khoản 8) và 24 giờ (trang tổng
///   hợp, mạng xã hội, Điều 34, 35); với website tự đăng bài thì Bộ luật Dân sự Điều 34 buộc gỡ mà không nêu giờ.
const DEADLINES: &[Deadlines] = &[Deadlines {
    from: "2024-12-25T00:00:00+07:00",
    authority: 24,
    urgent: 6,
    complaint: 48,
    self_found: 24,
}];

// Giữ sổ và bản gốc 24 tháng sau khi gỡ ẩn. Luật đòi nhật ký xử lý thông tin được đăng ít nhất 12 tháng (NĐ 333/2026 Điều 16
// khoản 6, Điều 20 khoản 3); lấy 24 cho khớp `engage`.
/// Months the record of a restriction is kept after it is lifted, with the original content.
pub const RESTRICTION_MONTHS: u32 = 24;

// Chữ người xử lý tự gõ trong sổ (căn cứ, số văn bản, ghi chú, lý do) có thể nêu tên người khiếu nại: là hồ sơ pháp lý nên không xoá theo yêu
// cầu, nhưng tự xoá sau ngần này tháng kể từ lúc gỡ ẩn (`restrictions_clean.rs`). Mặc định đúng mức tối thiểu của luật (hai điều trên): Luật
// 91/2025/QH15 Điều 3 khoản 3, Điều 14 khoản 1 không cho giữ dữ liệu cá nhân lâu hơn mức cần. Người vận hành đặt lâu hơn được, tới hạn của cả sổ.
/// The fewest months the free text of a record (basis, reference, note, reasons) is kept after its restriction is lifted. It may
/// name the person who complained: erase it then, and never later than [`RESTRICTION_MONTHS`].
pub const RESTRICTION_TEXT_MONTHS: u32 = 12;

/// Who said that something breaks the law: it sets how soon it has to be hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A competent authority asked for it. `urgent`: a threat to national security.
    Authority { urgent: bool },
    /// Someone it harms, or a rights holder, complained.
    Complaint,
    /// Found by the website itself.
    SelfFound,
}

impl Source {
    /// `authority`, `complaint` or `self_found`, as stored and answered.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Authority { .. } => "authority",
            Source::Complaint => "complaint",
            Source::SelfFound => "self_found",
        }
    }

    /// Whether it is an emergency request of the authorities.
    pub fn urgent(self) -> bool {
        matches!(self, Source::Authority { urgent: true })
    }

    /// Hạn ẩn, tính từ lúc nhận yêu cầu.
    pub(super) fn due_at(self, received_at: Timestamp) -> Result<Timestamp, Error> {
        let rule = DEADLINES
            .iter()
            // Ngày hỏng (lỗi khi sửa bảng) coi như đã hiệu lực, như `ai_label::NOTICE_RULES`.
            .rfind(|rule| {
                Timestamp::parse_rfc3339(rule.from).map_or(true, |from| from <= received_at)
            })
            .or(DEADLINES.first())
            .ok_or_else(out_of_range)?;
        let hours = match self {
            Source::Authority { urgent: true } => rule.urgent,
            Source::Authority { urgent: false } => rule.authority,
            Source::Complaint => rule.complaint,
            Source::SelfFound => rule.self_found,
        };
        received_at.checked_add(Duration::from_hours(hours)).ok_or_else(out_of_range)
    }
}

/// Lệnh ẩn đã gỡ trước mốc này thì hết hạn giữ.
pub(super) fn kept_since(now: Timestamp) -> Result<Timestamp, Error> {
    months_before(now, RESTRICTION_MONTHS)
}

/// Mốc `months` tháng trước `now`.
pub(super) fn months_before(now: Timestamp, months: u32) -> Result<Timestamp, Error> {
    let months = i32::try_from(months).map_err(|_| out_of_range())?;
    now.checked_add_months(-months).ok_or_else(out_of_range)
}

fn out_of_range() -> Error {
    Error::internal("a deadline of a content restriction is out of range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn han_theo_nguon() {
        let at = Timestamp::from_utc(2026, 12, 22, 8, 0, 0).unwrap();
        let hours = |source: Source| source.due_at(at).unwrap().since(at).as_hours();
        assert_eq!(hours(Source::Authority { urgent: true }), 6);
        assert_eq!(hours(Source::Authority { urgent: false }), 24);
        assert_eq!(hours(Source::Complaint), 48);
        assert_eq!(hours(Source::SelfFound), 24);
        assert_eq!(kept_since(at).unwrap(), Timestamp::from_utc(2024, 12, 22, 8, 0, 0).unwrap());
    }
}
