//! Con số do luật đặt, một chỗ. Căn cứ và ngày đọc: `docs/DECISIONS.md`, mục Module `customers`.

use autoxide_kernel::time::{Date, TimeZone, Timestamp};

/// Trẻ em là người dưới 16 tuổi (Luật Trẻ em 102/2016/QH13 Điều 1, hiệu lực 01/6/2017). Xử lý dữ liệu của trẻ cần người đại diện đồng ý
/// (Luật 91/2025/QH15 Điều 24, hiệu lực 01/01/2026), mà phần này chưa có chỗ ghi lời đồng ý đó, nên không nhận.
pub(crate) const CHILD_UNDER: i32 = 16;

/// Hôm nay ở Việt Nam: tuổi, quy tắc tích điểm và hạn điểm tính theo ngày ở đây, không theo UTC.
pub(crate) fn today() -> Date {
    day_of(Timestamp::now())
}

pub(crate) fn day_of(at: Timestamp) -> Date {
    // UTC+7 quanh năm.
    TimeZone::fixed(7 * 3600).map_or_else(|| at.date_utc(), |zone| at.date_in(&zone))
}

/// Người sinh ngày `born` chưa đủ tuổi vào ngày `today`.
pub(crate) fn is_child(born: Date, today: Date) -> bool {
    // Sinh 29/02 thì đủ tuổi vào 28/02 của năm không nhuận.
    born.checked_add_months(CHILD_UNDER * 12).is_none_or(|grown| today < grown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn du_tuoi_dung_ngay_sinh_nhat() {
        let date = |year, month, day| Date::new(year, month, day).unwrap();
        assert!(is_child(date(2010, 12, 27), date(2026, 12, 26)));
        assert!(!is_child(date(2010, 12, 26), date(2026, 12, 26)));
        assert!(!is_child(date(2008, 2, 29), date(2024, 2, 29)));
    }
}
