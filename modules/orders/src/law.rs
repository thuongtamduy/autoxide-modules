//! Con số do luật đặt, một chỗ, có ngày hiệu lực. Căn cứ và ngày đọc: `docs/DECISIONS.md`, mục Module `orders`.

use autoxide_kernel::time::{Date, TimeZone, Timestamp};

/// Một thời hạn luật đặt, có hiệu lực từ ngày `from` (`YYYY-MM-DD`) tới khi có dòng sau nó.
struct Term {
    from: &'static str,
    length: i32,
}

/// Người mua được chấm dứt hợp đồng giao kết từ xa vì thông tin sai hay thiếu, trong chừng này NGÀY từ lúc giao kết (Luật 19/2023/QH15 Điều 38 khoản 3).
const TERMINATION_DAYS: &[Term] = &[Term { from: "2024-07-01", length: 30 }];
/// Bên bán phải hoàn tiền trong chừng này NGÀY (Luật 19/2023/QH15 Điều 38 khoản 4).
const REFUND_DAYS: &[Term] = &[Term { from: "2024-07-01", length: 30 }];
/// Dữ liệu giao kết hợp đồng giữ ít nhất chừng này NĂM (Luật 122/2025/QH15).
const CONTRACT_YEARS: &[Term] = &[Term { from: "2026-07-01", length: 3 }];
/// Chứng từ kế toán ghi sổ giữ ít nhất chừng này NĂM từ cuối năm kế toán (Luật 88/2015/QH13 Điều 41, NĐ 174/2016/NĐ-CP Điều 13).
const BOOKS_YEARS: &[Term] = &[Term { from: "2017-01-01", length: 10 }];

/// Hàng chỉ bán cho người từ chừng này tuổi thì đơn đặt trên website không nhận tiền mặt: luật cấm với rượu, bia (Luật 44/2019/QH14 Điều 16 khoản 4, NĐ 24/2020/NĐ-CP Điều 6).
/// `catalog` chỉ nói tuổi, không nói vì sao, nên áp cho mọi hàng 18 tuổi trở lên.
pub(crate) const NO_CASH_AGE: i32 = 18;

/// Dòng đang áp dụng vào ngày `day`; trước dòng đầu tiên thì lấy dòng đầu tiên.
fn term(terms: &[Term], day: Date) -> i32 {
    let day = day.format("%Y-%m-%d");
    let rule = terms.iter().rev().find(|term| term.from <= day.as_str()).or(terms.first());
    rule.map_or(0, |rule| rule.length)
}

pub(crate) fn termination_days(at: Timestamp) -> i32 {
    term(TERMINATION_DAYS, today(at))
}

pub(crate) fn refund_days(at: Timestamp) -> i32 {
    term(REFUND_DAYS, today(at))
}

/// Tháng phải giữ dữ liệu giao kết của đơn đặt lúc `at`.
pub(crate) fn contract_months(at: Timestamp) -> i32 {
    term(CONTRACT_YEARS, today(at)) * 12
}

/// Tháng giữ đơn như chứng từ, kể từ lúc đặt. Thêm một năm vì luật tính từ CUỐI năm kế toán.
pub(crate) fn books_months(at: Timestamp) -> i32 {
    (term(BOOKS_YEARS, today(at)) + 1) * 12
}

/// Ngày ở Việt Nam (UTC+7 quanh năm) của một thời điểm.
pub(crate) fn today(at: Timestamp) -> Date {
    zone().map_or_else(|| at.date_utc(), |zone| at.date_in(&zone))
}

pub(crate) fn zone() -> Option<TimeZone> {
    TimeZone::fixed(7 * 3600)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dong_moi_chi_ap_tu_ngay_cua_no() {
        let terms =
            [Term { from: "2024-07-01", length: 30 }, Term { from: "2027-01-01", length: 45 }];
        let day = |year, month, day| Date::new(year, month, day).unwrap();
        assert_eq!(term(&terms, day(2023, 1, 1)), 30);
        assert_eq!(term(&terms, day(2026, 12, 31)), 30);
        assert_eq!(term(&terms, day(2027, 1, 1)), 45);
    }

    #[test]
    fn ngay_o_viet_nam_di_truoc_utc() {
        let at = Timestamp::parse_rfc3339("2026-12-31T17:00:00Z").unwrap();
        assert_eq!(today(at), Date::new(2027, 1, 1).unwrap());
    }
}
