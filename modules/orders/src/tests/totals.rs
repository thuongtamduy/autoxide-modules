//! Phép tính tiền của đơn, không database: ví dụ tính tay, và bất biến trên hàng nghìn đơn ngẫu nhiên.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::time::Date;
use modules_money::{Discount, Money, TaxMethod};

use crate::totals::{Cut, Draft, DraftLine, Rules, Settled, Sums, retax, share, total};

const VND: Currency = Currency::VND;
const REDUCED: &str = "vat.standard_reducible";

fn rules(year: i16, month: i8, day: i8, method: TaxMethod) -> Rules {
    Rules { day: Date::new(year, month, day).unwrap(), method }
}

fn draft(amount: i64, category: &str) -> Draft {
    let tax_category = (!category.is_empty()).then(|| category.to_owned());
    Draft { amount_minor: amount, tax_category }
}

fn line(parts: Vec<Draft>) -> DraftLine {
    DraftLine { price_includes_tax: true, ceiling_minor: None, parts }
}

/// Số giả ngẫu nhiên cố định theo hạt giống: hỏng ở đâu thì chạy lại ra đúng chỗ đó.
pub(super) struct Dice(pub(super) u64);

impl Dice {
    pub(super) fn roll(&mut self, below: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        i64::try_from(self.0 % u64::try_from(below).unwrap()).unwrap()
    }
}

#[test]
fn vi_du_tinh_tay() {
    // Hai dòng 8%, một dòng 10%, phí giao 8%, giảm 18.333 đ: tính tay từng bước.
    let lines = [
        line(vec![draft(100_000, REDUCED)]),
        line(vec![draft(33_333, REDUCED)]),
        line(vec![draft(50_000, "vat.standard")]),
    ];
    let cut = Cut { discount: Discount::amount(Money::new(18_333, VND)).unwrap(), lines: None };
    let fee = draft(30_000, REDUCED);
    let rules = rules(2026, 12, 20, TaxMethod::PerRate);
    let totals = total(VND, &lines, Some(&fee), &[cut], rules).unwrap();
    assert_eq!((totals.goods_minor, totals.discount_minor), (183_333, 18_333));
    assert_eq!((totals.shipping_minor, totals.total_minor), (30_000, 195_000));
    // Giảm 18.333 chia theo 100.000 : 33.333 : 50.000 = 10.000 + 3.333 + 5.000.
    let cuts: Vec<i64> = totals.lines.iter().map(|line| line[0].discount_minor).collect();
    assert_eq!(cuts, [10_000, 3_333, 5_000]);
    // 8%: 90.000 + 30.000 + 30.000 = 150.000 → thuế 11.111; 10%: 45.000 → 4.091.
    assert_eq!((totals.tax_minor, totals.net_minor), (15_202, 179_798));
    assert_eq!(totals.lines[2][0].tax_minor, 4_091);
    assert_eq!(totals.lines[0][0].tax_rate, "8%");
    assert!(totals.tax_known);
}

/// Hai cách làm tròn chỉ khác nhau ở phần thuế, không bao giờ ở số người mua trả.
#[test]
fn hai_cach_lam_tron() {
    let lines: Vec<DraftLine> = (0..10).map(|_| line(vec![draft(1_005, REDUCED)])).collect();
    let run = |method| total(VND, &lines, None, &[], rules(2026, 12, 20, method)).unwrap();
    let (rate, each) = (run(TaxMethod::PerRate), run(TaxMethod::PerLine));
    assert_eq!((rate.total_minor, each.total_minor), (10_050, 10_050));
    // Cả đơn: 10.050 × 8/108 = 744,4; từng dòng: 74,4 → 74 × 10.
    assert_eq!((rate.tax_minor, each.tax_minor), (744, 740));
}

/// Giá sỉ chưa thuế: cộng thuế, và không vượt giá mọi người trả.
#[test]
fn gia_si_khong_vuot_gia_niem_yet() {
    let wholesale = |amount, ceiling| DraftLine {
        price_includes_tax: false,
        ceiling_minor: Some(ceiling),
        parts: vec![draft(amount, REDUCED)],
    };
    let rules = rules(2026, 12, 20, TaxMethod::PerRate);
    let run = |line| total(VND, &[line], None, &[], rules).unwrap();
    assert_eq!(run(wholesale(100_000, 150_000)).total_minor, 108_000);
    let capped = run(wholesale(100_000, 107_999));
    assert_eq!((capped.total_minor, capped.net_minor + capped.tax_minor), (107_999, 107_999));
}

/// Chưa biết thuế: không tự đặt ra mức nào, và nói rõ.
#[test]
fn chua_biet_thue() {
    let rules = rules(2026, 12, 20, TaxMethod::PerRate);
    for category in ["", "khong.co.nhan.nay"] {
        let totals = total(VND, &[line(vec![draft(108_000, category)])], None, &[], rules).unwrap();
        assert_eq!((totals.total_minor, totals.tax_minor, totals.tax_known), (108_000, 0, false));
        assert_eq!(totals.lines[0][0].tax_rate, "");
    }
}

/// 8% tới hết 31/12/2026, 10% từ 01/01/2027: chốt lại thì số người mua trả từng phần giữ nguyên, chỉ phần thuế đổi.
#[test]
fn chot_thue_qua_nam_moi() {
    let parts: Vec<Settled> = [108_000, 33_333, 30_000]
        .map(|total_minor| Settled { total_minor, tax_category: Some(REDUCED.to_owned()) })
        .into();
    let run = |rules| retax(VND, &parts, rules).unwrap();
    for method in [TaxMethod::PerRate, TaxMethod::PerLine] {
        let (old, new) = (run(rules(2026, 12, 31, method)), run(rules(2027, 1, 1, method)));
        for ((old, new), part) in old.iter().zip(&new).zip(&parts) {
            assert_eq!((old.0 + old.1, new.0 + new.1), (part.total_minor, part.total_minor));
            assert_eq!((old.2.as_str(), new.2.as_str()), ("8%", "10%"));
        }
        // 108.000 × 8/108 và × 10/110; phần lẻ chia xuống dòng lệch nhiều nhất một đồng.
        assert!((8_000..=8_001).contains(&old[0].1) && (9_818..=9_819).contains(&new[0].1));
    }
}

const CATEGORIES: [&str; 6] =
    [REDUCED, "vat.standard", "vat.reduced", "vat.not_subject", "vat.zero", ""];

/// Hàng nghìn đơn ngẫu nhiên: mọi tổng khớp từng đồng, chốt lại thuế không đổi số phải trả, trả hết hàng từng cái một thì hoàn đúng số đã bán.
#[test]
fn bat_bien_tren_don_ngau_nhien() {
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    for round in 0..4_000 {
        let method = if dice.roll(2) == 0 { TaxMethod::PerRate } else { TaxMethod::PerLine };
        let rules = rules(2026, 12, 20, method);
        let mut lines = Vec::new();
        for _ in 0..=dice.roll(6) {
            let parts = (0..=dice.roll(3))
                .map(|_| {
                    let big = if dice.roll(20) == 0 { 90_000_000_000 } else { 3_000_000 };
                    let category = CATEGORIES[usize::try_from(dice.roll(6)).unwrap()];
                    draft(dice.roll(big), category)
                })
                .collect::<Vec<_>>();
            let sum: i64 = parts.iter().map(|part| part.amount_minor).sum();
            let price_includes_tax = dice.roll(4) > 0;
            let ceiling_minor = Some(sum + dice.roll(sum / 5 + 1));
            lines.push(DraftLine { price_includes_tax, ceiling_minor, parts });
        }
        let fee = (dice.roll(2) == 0).then(|| draft(dice.roll(100_000), REDUCED));
        let mut cuts = Vec::new();
        for _ in 0..dice.roll(3) {
            let discount = if dice.roll(2) == 0 {
                Discount::amount(Money::new(1 + dice.roll(2_000_000), VND)).unwrap()
            } else {
                Discount::percent(format!("{}%", 1 + dice.roll(100)).parse().unwrap()).unwrap()
            };
            let some = i64::try_from(lines.len()).unwrap();
            let lines =
                (dice.roll(3) == 0).then(|| vec![usize::try_from(dice.roll(some)).unwrap()]);
            cuts.push(Cut { discount, lines });
        }
        let place = format!("vòng {round}: {lines:?} {fee:?} {cuts:?} {method:?}");
        let totals = total(VND, &lines, fee.as_ref(), &cuts, rules).unwrap();
        let all: Vec<_> = totals.lines.iter().flatten().chain(&totals.shipping).cloned().collect();
        let sums = Sums::of(VND, &all).unwrap();
        assert_eq!(sums.total_minor, totals.total_minor, "{place}");
        assert_eq!((sums.net_minor, sums.tax_minor), (totals.net_minor, totals.tax_minor));
        assert_eq!(totals.net_minor + totals.tax_minor, totals.total_minor, "{place}");
        assert_eq!(
            totals.goods_minor - totals.discount_minor + totals.shipping_minor,
            totals.total_minor,
            "{place}"
        );
        assert_eq!(totals.discounts.iter().sum::<i64>(), totals.discount_minor, "{place}");
        for (line, given) in totals.lines.iter().zip(&lines) {
            assert_eq!(line.len(), given.parts.len());
            let amount: i64 = line.iter().map(|part| part.amount_minor).sum();
            if !given.price_includes_tax {
                assert!(amount <= given.ceiling_minor.unwrap(), "{place}");
            }
        }
        for part in &all {
            assert_eq!(part.net_minor + part.tax_minor, part.total_minor, "{place}");
            assert_eq!(part.amount_minor - part.discount_minor, part.total_minor, "{place}");
            assert!(part.net_minor >= 0 && part.tax_minor >= 0 && part.discount_minor >= 0);
        }
        if totals.shipping.as_ref().is_some_and(|fee| fee.discount_minor != 0) {
            panic!("giảm giá trừ vào phí giao: {place}");
        }
        // Chốt lại ở năm sau.
        let settled: Vec<Settled> = all
            .iter()
            .enumerate()
            .map(|(at, part)| {
                let category = CATEGORIES[at % 6];
                let tax_category = (!category.is_empty()).then(|| category.to_owned());
                Settled { total_minor: part.total_minor, tax_category }
            })
            .collect();
        let next = Rules { day: Date::new(2027, 1, 1).unwrap(), method };
        for ((net, tax, _), part) in retax(VND, &settled, next).unwrap().iter().zip(&all) {
            assert_eq!(net + tax, part.total_minor, "{place}");
        }
        // Trả từng đợt lẻ của một phần.
        let part = &all[0];
        let quantity = 1 + dice.roll(40);
        let (mut from, mut back) = (0, (0, 0));
        while from < quantity {
            let count = 1 + dice.roll(quantity - from);
            let sums = share(VND, (part.net_minor, part.tax_minor), quantity, from, count).unwrap();
            assert_eq!(sums.net_minor + sums.tax_minor, sums.total_minor);
            assert!(sums.total_minor >= 0);
            back = (back.0 + sums.net_minor, back.1 + sums.tax_minor);
            from += count;
        }
        assert_eq!(back, (part.net_minor, part.tax_minor), "{place}");
    }
}

/// Số quá lớn là lỗi có mã, không bao giờ tràn thành số khác.
#[test]
fn so_qua_lon() {
    let rules = rules(2026, 12, 20, TaxMethod::PerRate);
    for amounts in [vec![999_999_999_999_999, 1], vec![i64::MAX, 1], vec![i64::MAX, i64::MAX]] {
        let lines: Vec<DraftLine> =
            amounts.into_iter().map(|one| line(vec![draft(one, REDUCED)])).collect();
        let error = total(VND, &lines, None, &[], rules).unwrap_err();
        assert_eq!(error.code(), "orders.amount_too_large");
    }
}
