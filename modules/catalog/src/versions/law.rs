//! Phải giữ bản đã đăng bao lâu: MỘT chỗ, kèm căn cứ và ngày hiệu lực (`docs/DECISIONS.md`, mục `catalog`, "Bản đã đăng"). Luật đổi thì thêm
//! dòng vào [`KEPT`], không sửa dòng cũ.

use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;

/// Số tháng giữ, tính từ lúc một bản THÔI công khai: chặt hơn luật (luật tính từ lúc đăng), nên một bản đăng nhiều năm rồi mới sửa vẫn còn
/// đủ hạn để đối chiếu.
struct Kept {
    /// Ngày hiệu lực (RFC 3339, giờ Việt Nam).
    from: &'static str,
    content_months: i32,
    label_months: i32,
}

/// - `content_months`: Luật Thương mại điện tử 122/2025/QH15 Điều 16 khoản 1 điểm d (01/7/2026): thông tin hàng hoá đã đăng truy cập được ít
///   nhất 01 năm.
/// - `label_months`: NĐ 37/2026/NĐ-CP Điều 41 khoản 6 điểm c (23/01/2026): dữ liệu nhãn giữ ít nhất 05 năm.
const KEPT: &[Kept] =
    &[Kept { from: "2026-01-23T00:00:00+07:00", content_months: 12, label_months: 60 }];

/// Bản thôi công khai trước mốc này thì hết hạn giữ: (phần nội dung, dữ liệu nhãn).
pub(crate) fn kept_since(now: Timestamp) -> Result<(Timestamp, Timestamp), Error> {
    // Hạn mới áp cho cả bản cũ: bản nào còn giữ được thì phải theo luật đang có hiệu lực.
    let rule = KEPT
        .iter()
        // Ngày hỏng (lỗi khi sửa bảng) coi như đã hiệu lực, như `content`.
        .rfind(|rule| Timestamp::parse_rfc3339(rule.from).map_or(true, |from| from <= now))
        .or(KEPT.first())
        .ok_or_else(out_of_range)?;
    let since = |months: i32| now.checked_add_months(-months).ok_or_else(out_of_range);
    Ok((since(rule.content_months)?, since(rule.label_months.max(rule.content_months))?))
}

fn out_of_range() -> Error {
    Error::internal("the retention period of published versions is out of range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn han_giu() {
        let day = |year| Timestamp::from_utc(year, 12, 23, 0, 0, 0).unwrap();
        assert_eq!(kept_since(day(2026)).unwrap(), (day(2025), day(2021)));
    }
}
