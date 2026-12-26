//! Tính phí giao từ một bảng phí: hàm thuần, không database, không đồng hồ. Mọi phép tiền qua `modules_money`.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use modules_money::Money;
use uuid::Uuid;

use crate::entity::Rate;
use crate::errors;

/// Thứ phải giao đi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Load {
    /// Cân nặng thật, gam.
    pub grams: i64,
    /// Thể tích, mm³.
    pub volume: i64,
    /// Cạnh dài nhất của món lớn nhất.
    pub longest_mm: i32,
}

impl Load {
    /// Thêm `count` cái nặng `grams`, cạnh `sides`. Số quá lớn thì dừng ở trần: bảng phí nào cũng sẽ từ chối nó.
    pub(crate) fn add(
        &mut self,
        count: i64,
        grams: Option<i32>,
        sides: (Option<i32>, Option<i32>, Option<i32>),
    ) {
        let grams = i64::from(grams.unwrap_or(0));
        self.grams = self.grams.saturating_add(grams.saturating_mul(count));
        if let (Some(length), Some(width), Some(height)) = sides {
            let one = i64::from(length).saturating_mul(width.into()).saturating_mul(height.into());
            self.volume = self.volume.saturating_add(one.saturating_mul(count));
        }
        let longest = [sides.0, sides.1, sides.2].into_iter().flatten().max().unwrap_or(0);
        self.longest_mm = self.longest_mm.max(longest);
    }

    /// Số gam tính phí: cân nặng thật hay quy đổi từ thể tích, số nào lớn hơn. `divisor`: bao nhiêu cm³ tính bằng 1 kg.
    /// (mm³ / 1000 = cm³; cm³ / divisor = kg; × 1000 = gam, nên hai số 1000 triệt tiêu.)
    pub(crate) fn chargeable(self, divisor: Option<i32>) -> i64 {
        let by_volume = divisor.filter(|divisor| *divisor > 0).map_or(0, |divisor| {
            let divisor = i64::from(divisor);
            self.volume / divisor + i64::from(self.volume % divisor != 0)
        });
        self.grams.max(by_volume)
    }
}

/// Vùng của một dòng phí khớp với địa chỉ tới mức nào: xã rõ hơn tỉnh, tỉnh rõ hơn "mọi nơi".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Match {
    Everywhere,
    Province,
    Commune,
}

/// Dòng phí áp cho địa chỉ này: `matches` nói vùng nào khớp tới đâu. Vùng rõ nhất thắng TRƯỚC, rồi mới tới tiền hàng và cân nặng: vùng xa có bảng riêng thì
/// không bao giờ rơi về giá chung. Trong cùng vùng: mốc tiền hàng cao nhất, rồi khung cân nặng hẹp nhất, rồi dòng đứng trước.
pub(crate) fn pick(
    rates: &[Rate],
    matches: impl Fn(Uuid) -> Option<Match>,
    grams: i64,
    goods_minor: i64,
) -> Option<&Rate> {
    let place = |rate: &Rate| match rate.zone_id {
        None => Some(Match::Everywhere),
        Some(zone) => matches(zone),
    };
    let best = rates.iter().filter_map(place).max()?;
    let fits = |rate: &&Rate| {
        place(rate) == Some(best)
            && goods_minor >= rate.from_goods_minor
            && rate.up_to_grams.is_none_or(|most| grams <= most)
    };
    rates.iter().filter(fits).min_by_key(|rate| {
        (
            std::cmp::Reverse(rate.from_goods_minor),
            rate.up_to_grams.unwrap_or(i64::MAX),
            rate.position,
        )
    })
}

/// Phí của một dòng: phí gốc, cộng từng nấc cân nặng vượt, hay 0 khi tiền hàng đủ mức miễn phí.
pub(crate) fn fee(
    rate: &Rate,
    currency: Currency,
    grams: i64,
    goods_minor: i64,
) -> Result<i64, Error> {
    if rate.free_from_minor.is_some_and(|from| goods_minor >= from) {
        return Ok(0);
    }
    let base = Money::new(rate.fee_minor, currency);
    let over = grams - rate.base_grams;
    let steps = match rate.step_grams {
        Some(step) if step > 0 && over > 0 => over / step + i64::from(over % step != 0),
        _ => 0,
    };
    let more = Money::new(rate.step_fee_minor, currency).times(steps).map_err(errors::money)?;
    Ok(base.plus(more).map_err(errors::money)?.minor())
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::db::TenantKey;
    use autoxide_kernel::tenancy::TenantId;

    use super::*;

    fn rate(position: i32, zone: Option<u128>, fee: i64) -> Rate {
        Rate {
            id: Uuid::from_u128(position as u128 + 100),
            tenant_id: TenantKey::new(TenantId::from_uuid(Uuid::nil())),
            tariff_id: Uuid::nil(),
            position,
            zone_id: zone.map(Uuid::from_u128),
            from_goods_minor: 0,
            up_to_grams: None,
            fee_minor: fee,
            base_grams: 1000,
            step_grams: Some(500),
            step_fee_minor: 5_000,
            free_from_minor: None,
            min_days: None,
            max_days: None,
        }
    }

    #[test]
    fn phi_theo_nac_can_nang() {
        let one = rate(0, None, 20_000);
        let fee = |grams| fee(&one, Currency::VND, grams, 0).unwrap();
        assert_eq!(
            [0, 999, 1000, 1001, 1500, 1501].map(fee),
            [20_000, 20_000, 20_000, 25_000, 25_000, 30_000]
        );
        // Không có nấc thì nặng mấy cũng một phí.
        let flat = Rate { step_grams: None, ..one };
        assert_eq!(super::fee(&flat, Currency::VND, 1_000_000, 0).unwrap(), 20_000);
    }

    #[test]
    fn mien_phi_tu_dung_muc() {
        let one = Rate { free_from_minor: Some(500_000), ..rate(0, None, 20_000) };
        let fee = |goods| fee(&one, Currency::VND, 9_000, goods).unwrap();
        assert_eq!((fee(499_999), fee(500_000)), (100_000, 0));
    }

    #[test]
    fn so_qua_lon_la_loi_khong_phai_so_sai() {
        let one = Rate { step_fee_minor: i64::MAX, ..rate(0, None, 1) };
        assert!(fee(&one, Currency::VND, 3_000, 0).is_err());
    }

    #[test]
    fn can_nang_quy_doi() {
        let mut load = Load::default();
        // Hộp 30 × 20 × 10 cm nặng 300 g: 6000 cm³ / 5000 = 1,2 kg.
        load.add(1, Some(300), (Some(300), Some(200), Some(100)));
        assert_eq!((load.chargeable(Some(5000)), load.chargeable(None)), (1200, 300));
        load.add(2, None, (Some(301), None, Some(1)));
        assert_eq!((load.grams, load.longest_mm), (300, 301));
        load.add(1, None, (Some(1), Some(1), Some(1)));
        assert_eq!(load.chargeable(Some(5000)), 1201, "phần lẻ làm tròn lên");
        load.add(i64::MAX, Some(i32::MAX), (Some(i32::MAX), Some(i32::MAX), Some(i32::MAX)));
        assert_eq!(load.chargeable(Some(1)), i64::MAX);
    }

    #[test]
    fn vung_ro_nhat_thang_truoc() {
        let far = Rate { up_to_grams: Some(5_000), ..rate(2, Some(1), 60_000) };
        let rates = [rate(0, None, 20_000), rate(1, Some(2), 40_000), far];
        let there = |zone: Uuid| match zone.as_u128() {
            1 => Some(Match::Commune),
            2 => Some(Match::Province),
            _ => None,
        };
        let fee = |grams| pick(&rates, there, grams, 0).map(|rate| rate.fee_minor);
        assert_eq!(fee(5_000), Some(60_000));
        // Quá nặng với vùng đó: không giao, chứ không lấy giá của vùng rộng hơn.
        assert_eq!(fee(5_001), None);
        let nowhere = |_: Uuid| None;
        assert_eq!(pick(&rates, nowhere, 1, 0).map(|rate| rate.fee_minor), Some(20_000));
        assert!(pick(&rates[1..], nowhere, 1, 0).is_none());
    }

    #[test]
    fn moc_tien_hang_va_khung_can_nang() {
        let rates = [
            Rate { up_to_grams: Some(2_000), ..rate(0, None, 20_000) },
            Rate { up_to_grams: Some(1_000), ..rate(1, None, 10_000) },
            Rate { from_goods_minor: 300_000, ..rate(2, None, 5_000) },
        ];
        let fee = |grams, goods| pick(&rates, |_| None, grams, goods).map(|rate| rate.fee_minor);
        assert_eq!(
            [fee(1_000, 0), fee(1_001, 0), fee(2_001, 0), fee(9_999, 300_000)],
            [Some(10_000), Some(20_000), None, Some(5_000)]
        );
    }
}
