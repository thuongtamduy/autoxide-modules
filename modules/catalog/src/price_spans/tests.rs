//! Hàm thuần dựng khoảng giờ. `every_write.rs`: cả bảng so với hàm tính giá, sau mọi loại lệnh.

pub(crate) mod every_write;

use super::*;

fn hour(hour: i8) -> Timestamp {
    Timestamp::from_utc(2030, 1, 1, hour, 0, 0).unwrap()
}

#[test]
fn noi_khoang_cung_gia() {
    let spans = joined([(start(), 5), (hour(1), 5), (hour(2), 7), (hour(3), 5)]);
    assert_eq!(spans, [(start(), hour(2), 5), (hour(2), hour(3), 7), (hour(3), end(), 5)]);
    assert_eq!(joined([]), []);
}

#[test]
fn thap_nhat_theo_gio() {
    let one = joined([(start(), 5), (hour(2), 9)]);
    let two = joined([(start(), 6), (hour(3), 4)]);
    assert_eq!(
        lowest(&[one, two]),
        [(start(), hour(2), 5), (hour(2), hour(3), 6), (hour(3), end(), 4)]
    );
}

#[test]
fn khoang_gia() {
    let fields = ["price_min", "price_max"];
    assert!(PriceRange::check(None, None, fields).unwrap().is_open());
    assert!(PriceRange::check(Some(5), Some(5), fields).is_ok());
    assert!(PriceRange::check(Some(6), Some(5), fields).is_err());
    assert!(PriceRange::check(Some(-1), None, fields).is_err());
    assert!(PriceRange::check(None, Some(AMOUNT_MAX + 1), fields).is_err());
}
