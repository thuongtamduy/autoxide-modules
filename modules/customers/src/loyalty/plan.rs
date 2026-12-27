//! Phép tính của chương trình: hàm thuần, không database, không đồng hồ. Tiền đi qua `modules_money`; ĐIỂM là số nguyên không có đơn vị tiền nên tính ở đây, bằng `i128`.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::time::Date;
use modules_money::{Money, MoneyError, Ratio, RoundingMode};

use super::entity::{Bucket, Tier};

/// Số điểm lớn nhất của một lần tính: xa trên mọi chương trình thật, và cộng cả triệu lần vẫn vừa `i64`.
pub(crate) const POINTS_MAX: i64 = 1_000_000_000_000;

pub(crate) fn unexpected(error: MoneyError) -> Error {
    Error::internal(error)
}

/// Điểm của `base` tiền hàng: `points` điểm cho mỗi `per`, nhân `percent`% của hạng, làm tròn XUỐNG một lần.
pub(crate) fn earned(base: i64, points: i64, per: i64, percent: i32) -> i64 {
    if base <= 0 || points <= 0 || per <= 0 || percent <= 0 {
        return 0;
    }
    // Nhân hai lần đầu có thể tràn cả `i128` về lý thuyết; bão hoà rồi chặn ở trần thì vẫn đúng.
    let exact = i128::from(base).saturating_mul(points.into()).saturating_mul(percent.into());
    let whole = exact / i128::from(per).saturating_mul(100);
    i64::try_from(whole).unwrap_or(POINTS_MAX).min(POINTS_MAX)
}

/// Phần của mỗi đồng tiền hàng mà điểm trả lại cho người mua, khi hạng tích nhanh nhất tích `percent`%.
pub(crate) fn given_back(points: i64, per: i64, value: i64, percent: i32) -> Result<Ratio, Error> {
    let top = i128::from(points) * i128::from(value) * i128::from(percent);
    let top = i64::try_from(top).map_err(Error::internal)?;
    let bottom = per.checked_mul(100).ok_or_else(|| Error::internal("a rate is too large"))?;
    Ratio::new(top, bottom).map_err(unexpected)
}

/// Một dòng hàng đang xét trả bằng điểm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Goods {
    /// Còn phải trả sau mọi khoản giảm khác.
    pub amount: i64,
    /// Giá ngay trước mọi khuyến mại, cả giá tạm thời.
    pub normal: i64,
    /// Luật cho khuyến mại.
    pub promotable: bool,
}

/// Mỗi dòng còn bớt được nhiều nhất bao nhiêu: giá không xuống dưới `1 - cut` giá trước khuyến mại. Làm tròn để không vượt dù một đồng.
pub(crate) fn rooms(currency: Currency, goods: &[Goods], cut: Ratio) -> Result<Vec<i64>, Error> {
    let room = |line: &Goods| {
        if !line.promotable {
            return Ok(0);
        }
        let normal = Money::new(line.normal.max(line.amount), currency);
        let most = normal.times_ratio(cut, RoundingMode::Down)?;
        let already = normal.minus(Money::new(line.amount, currency))?;
        Ok(most.minus(already)?.minor().clamp(0, line.amount.max(0)))
    };
    goods.iter().map(room).collect::<Result<_, MoneyError>>().map_err(unexpected)
}

/// Tiền nhiều nhất trả được bằng điểm cho cả đơn: tổng các dòng, và không quá `percent`% tiền các dòng được khuyến mại.
pub(crate) fn most_minor(
    currency: Currency,
    goods: &[Goods],
    rooms: &[i64],
    percent: i32,
) -> Result<i64, Error> {
    let money = |minor: i64| Money::new(minor, currency);
    let sum = |amounts: Vec<Money>| Money::sum(currency, amounts).map_err(unexpected);
    let room = sum(rooms.iter().map(|minor| money(*minor)).collect())?;
    let paid = goods.iter().filter(|line| line.promotable).map(|line| money(line.amount));
    let paid = sum(paid.collect())?;
    let share = Ratio::percent(percent.into()).map_err(unexpected)?;
    let cap = paid.times_ratio(share, RoundingMode::Down).map_err(unexpected)?;
    Ok(room.minor().min(cap.minor()).max(0))
}

/// Chia `minor` xuống các dòng theo chỗ còn lại của chúng; không dòng nào vượt chỗ của nó.
pub(crate) fn share_out(
    currency: Currency,
    minor: i64,
    rooms: &[i64],
) -> Result<Vec<(usize, i64)>, Error> {
    if minor == 0 {
        return Ok(Vec::new());
    }
    let shares = Money::new(minor, currency).allocate(rooms).map_err(unexpected)?;
    let shares = shares.into_iter().map(Money::minor).enumerate();
    Ok(shares.filter(|(_, share)| *share > 0).collect())
}

/// Điểm lấy ra từ các ngăn cho một đơn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Redeemed {
    /// (vị trí ngăn trong danh sách đưa vào, số điểm).
    pub taken: Vec<(usize, i64)>,
    pub points: i64,
    pub minor: i64,
}

/// Lấy tối đa `wanted` điểm, bớt tối đa `room` tiền, điểm sắp hết hạn trước. Kết quả chỉ tuỳ vào đầu vào: xem trước và đặt thật ra cùng một số.
pub(crate) fn redeem(
    buckets: &[Bucket],
    currency: &str,
    today: Date,
    wanted: i64,
    room: i64,
) -> Redeemed {
    let mut order: Vec<usize> = (0..buckets.len()).collect();
    order.sort_by_key(|at| (buckets[*at].expires_on, buckets[*at].value_minor));
    let mut found = Redeemed::default();
    for at in order {
        let bucket = &buckets[at];
        let usable = bucket.points > 0
            && bucket.currency == currency
            && bucket.expires_on >= today
            && bucket.value_minor > 0;
        if !usable {
            continue;
        }
        let fits = (room - found.minor) / bucket.value_minor;
        let points = bucket.points.min(wanted - found.points).min(fits);
        if points > 0 {
            found.points += points;
            // Không tràn: `points <= room / value`.
            found.minor += points * bucket.value_minor;
            found.taken.push((at, points));
        }
    }
    found
}

/// Ngày cuối của tháng thứ `months` sau tháng của `day`.
pub(crate) fn month_end_after(day: Date, months: i32) -> Date {
    day.first_of_month().checked_add_months(months).unwrap_or(day).last_of_month()
}

/// Hạng cao nhất mà `measured` đạt. `tiers` xếp theo `rank` tăng dần.
pub(crate) fn reached(tiers: &[Tier], measured: i64) -> Option<&Tier> {
    tiers.iter().rev().find(|tier| tier.threshold <= measured)
}

/// Hạng đang giữ của một người.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Standing {
    pub tier: Option<uuid::Uuid>,
    pub until: Option<Date>,
}

/// Kết quả một lần xét hạng.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Stay,
    /// Giữ hạng thêm một kỳ.
    Renew(Date),
    Up(uuid::Uuid, Date),
    /// Xuống hạng đạt được, hay không còn hạng nào.
    Down(Option<(uuid::Uuid, Date)>),
    /// Hạng cũ không còn trong chương trình.
    Removed(Option<(uuid::Uuid, Date)>),
}

/// Xét hạng: lên thì ngay, xuống thì chỉ sau ngày giữ hạng.
pub(crate) fn review(
    tiers: &[Tier],
    now: Standing,
    measured: i64,
    today: Date,
    keep_months: i32,
) -> Verdict {
    let until = month_end_after(today, keep_months);
    let target = reached(tiers, measured);
    let landed = target.map(|tier| (tier.tier_id, until));
    let Some(held) = now.tier else {
        return landed.map_or(Verdict::Stay, |(tier, until)| Verdict::Up(tier, until));
    };
    let Some(held) = tiers.iter().find(|tier| tier.tier_id == held) else {
        return Verdict::Removed(landed);
    };
    if let Some(higher) = target.filter(|tier| tier.rank > held.rank) {
        return Verdict::Up(higher.tier_id, until);
    }
    if now.until.is_some_and(|until| today <= until) {
        return Verdict::Stay;
    }
    match target {
        Some(same) if same.rank == held.rank => Verdict::Renew(until),
        _ => Verdict::Down(landed),
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::db::TenantKey;
    use autoxide_kernel::tenancy::TenantId;
    use uuid::Uuid;

    use super::*;

    fn day(year: i16, month: i8, day: i8) -> Date {
        Date::new(year, month, day).unwrap()
    }

    fn bucket(points: i64, value: i64, expires_on: Date) -> Bucket {
        Bucket {
            tenant_id: TenantKey::new(TenantId::from_uuid(Uuid::nil())),
            customer_id: Uuid::nil(),
            era: Uuid::nil(),
            value_minor: value,
            currency: "VND".to_owned(),
            expires_on,
            points,
            gone: 0,
        }
    }

    fn tier(rank: i32, threshold: i64) -> Tier {
        Tier {
            id: Uuid::from_u128(100),
            tenant_id: TenantKey::new(TenantId::from_uuid(Uuid::nil())),
            version_id: Uuid::nil(),
            tier_id: id(rank),
            rank,
            name: rank.to_string(),
            name_en: None,
            threshold,
            earn_percent: 100,
            price_list_id: None,
            benefits: None,
            benefits_en: None,
        }
    }

    fn id(rank: i32) -> Uuid {
        Uuid::from_u128(u128::try_from(rank).unwrap())
    }

    #[test]
    fn tich_diem_lam_tron_xuong_mot_lan() {
        // 1 điểm mỗi 10.000 đ.
        assert_eq!(earned(99_999, 1, 10_000, 100), 9);
        assert_eq!(earned(100_000, 1, 10_000, 100), 10);
        // Hạng gấp rưỡi: nhân trước, tròn sau (14,9 → 14; tròn hai lần thì ra 13).
        assert_eq!(earned(99_999, 1, 10_000, 150), 14);
        for nothing in [earned(0, 1, 1, 100), earned(-5, 1, 1, 100), earned(100, 0, 1, 100)] {
            assert_eq!(nothing, 0);
        }
        assert_eq!(earned(i64::MAX, i64::MAX, 1, i32::MAX), POINTS_MAX);
    }

    #[test]
    fn cho_con_lai_cua_tung_dong() {
        let half = Ratio::percent(50).unwrap();
        let goods = [
            // Chưa giảm gì: bớt được một nửa, tròn xuống.
            Goods { amount: 99_999, normal: 99_999, promotable: true },
            // Đang giảm 30%: còn 20% của giá cũ.
            Goods { amount: 70_000, normal: 100_000, promotable: true },
            // Đã giảm quá nửa (đợt khuyến mại tập trung): không còn chỗ.
            Goods { amount: 40_000, normal: 100_000, promotable: true },
            Goods { amount: 100_000, normal: 100_000, promotable: false },
        ];
        let rooms = rooms(Currency::VND, &goods, half).unwrap();
        assert_eq!(rooms, [49_999, 20_000, 0, 0]);
        // 30% của 209.999 đ hàng được khuyến mại.
        assert_eq!(most_minor(Currency::VND, &goods, &rooms, 30).unwrap(), 62_999);
        assert_eq!(most_minor(Currency::VND, &goods, &rooms, 100).unwrap(), 69_999);
        for minor in [1, 2, 3, 35_000, 69_998, 69_999] {
            let shares = share_out(Currency::VND, minor, &rooms).unwrap();
            assert_eq!(shares.iter().map(|(_, share)| share).sum::<i64>(), minor);
            assert!(shares.iter().all(|(at, share)| *share <= rooms[*at]), "{minor}: {shares:?}");
        }
    }

    #[test]
    fn diem_sap_het_han_dung_truoc() {
        let today = day(2026, 8, 20);
        let buckets = [
            bucket(100, 100, day(2027, 1, 31)),
            bucket(50, 100, day(2026, 8, 31)),
            bucket(70, 100, day(2026, 8, 19)),
            bucket(-20, 100, day(2026, 12, 31)),
            bucket(10, 1_000, day(2026, 8, 31)),
        ];
        let all = redeem(&buckets, "VND", today, i64::MAX, i64::MAX);
        assert_eq!(all.taken, [(1, 50), (4, 10), (0, 100)]);
        assert_eq!((all.points, all.minor), (160, 25_000));
        // Chỗ còn 5.950 đ: 50 điểm × 100, ngăn 1.000 đ không vừa, thêm 9 điểm × 100.
        let some = redeem(&buckets, "VND", today, i64::MAX, 5_950);
        assert_eq!((some.taken, some.minor), (vec![(1, 50), (0, 9)], 5_900));
        let few = redeem(&buckets, "VND", today, 55, i64::MAX);
        assert_eq!((few.points, few.minor), (55, 10_000));
        assert_eq!(redeem(&buckets, "USD", today, 55, i64::MAX), Redeemed::default());
    }

    #[test]
    fn cuoi_thang() {
        assert_eq!(month_end_after(day(2026, 1, 31), 1), day(2026, 2, 28));
        assert_eq!(month_end_after(day(2026, 8, 20), 12), day(2027, 8, 31));
        assert_eq!(month_end_after(day(2026, 8, 31), 0), day(2026, 8, 31));
    }

    #[test]
    fn len_ngay_xuong_khi_het_han_giu() {
        let tiers = [tier(1, 100), tier(2, 500)];
        let today = day(2026, 8, 20);
        let until = day(2027, 8, 31);
        let held = |rank: i32, until: Date| Standing { tier: Some(id(rank)), until: Some(until) };
        let nobody = Standing { tier: None, until: None };
        let see = |now, measured| review(&tiers, now, measured, today, 12);
        assert_eq!(see(nobody, 99), Verdict::Stay);
        assert_eq!(see(nobody, 100), Verdict::Up(id(1), until));
        assert_eq!(see(nobody, 9_999), Verdict::Up(id(2), until));
        assert_eq!(see(held(1, today), 600), Verdict::Up(id(2), until));
        // Ngày cuối vẫn còn giữ.
        assert_eq!(see(held(2, today), 0), Verdict::Stay);
        let over = day(2026, 8, 19);
        assert_eq!(see(held(2, over), 500), Verdict::Renew(until));
        assert_eq!(see(held(2, over), 100), Verdict::Down(Some((id(1), until))));
        assert_eq!(see(held(2, over), 0), Verdict::Down(None));
        assert_eq!(see(held(9, today), 100), Verdict::Removed(Some((id(1), until))));
        assert_eq!(see(held(9, today), 0), Verdict::Removed(None));
    }

    #[test]
    fn phan_tra_lai_nguoi_mua() {
        // 1 điểm / 10.000 đ, 1 điểm = 100 đ, hạng cao nhất gấp đôi: 2%.
        assert_eq!(given_back(1, 10_000, 100, 200).unwrap(), Ratio::percent(2).unwrap());
    }
}
