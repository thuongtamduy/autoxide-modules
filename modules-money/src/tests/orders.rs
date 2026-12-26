use super::*;

#[test]
fn khong_chiu_thue_va_thue_suat_0_tach_rieng() {
    let lines = [line(vnd(100), "0%"), line(vnd(200), "not_subject"), line(vnd(300), "0.0%")];
    let total = vietnam().total(&lines, &[]).unwrap();
    let rates: Vec<_> =
        total.rates.iter().map(|one| (one.tax.to_string(), parts(one.taxed))).collect();
    assert_eq!(
        rates,
        [("not_subject".to_owned(), (200, 0, 200)), ("0%".to_owned(), (400, 0, 400))]
    );
}

#[test]
fn giam_gia_lan_luot_tren_phan_con_lai() {
    let lines = [line(vnd(100_000), "8%"), line(vnd(50_000), "8%")];
    let ten = Discount::percent(ratio("10%")).unwrap();
    let twenty = Discount::amount(vnd(20_000)).unwrap();
    let both = |discounts: &[Discount]| {
        let total = vietnam().total(&lines, discounts).unwrap();
        (minors(&total.discounts), total.payable.minor())
    };
    assert_eq!(both(&[ten.clone(), twenty.clone()]), (vec![15_000, 20_000], 115_000));
    assert_eq!(both(&[twenty, ten]), (vec![20_000, 13_000], 117_000));
}

#[test]
fn giam_gia_chi_cho_mot_so_dong() {
    let lines = [line(vnd(100_000), "8%"), line(vnd(50_000), "5%"), line(vnd(0), "8%")];
    let half = Discount::percent(ratio("50%")).unwrap();
    let total = vietnam().total(&lines, &[half.clone().on_lines([1, 1])]).unwrap();
    let off: Vec<i64> = total.lines.iter().map(|one| one.discount.minor()).collect();
    assert_eq!(off, [0, 25_000, 0]);
    let none = vietnam().total(&lines, &[half.clone().on_lines([])]).unwrap();
    assert_eq!(none.payable, vnd(150_000));
    let unknown = vietnam().total(&lines, &[half.on_lines([0, 3])]);
    assert_eq!(unknown, Err(MoneyError::UnknownLine { index: 3 }));
}

#[test]
fn dong_le_cua_giam_gia_khong_theo_thu_tu_dong() {
    // Hai dòng bằng tiền, khác thuế, giảm 1 đồng: đồng đó luôn rơi vào mức thuế thấp hơn.
    let discount = [Discount::amount(vnd(1)).unwrap()];
    let (five, ten) = (line(vnd(1_000), "5%"), line(vnd(1_000), "10%"));
    let one = vietnam().total(&[five, ten], &discount).unwrap();
    let other = vietnam().total(&[ten, five], &discount).unwrap();
    assert_eq!(one.rates, other.rates);
    assert_eq!(one.lines[0].discount, vnd(1));
    assert_eq!(other.lines[1].discount, vnd(1));
}

#[test]
fn giam_het_thi_thue_bang_khong() {
    let lines = [line(vnd(99_999), "8%"), line(vnd(1), "5%")];
    for tax_method in [TaxMethod::PerRate, TaxMethod::PerLine] {
        let policy = Policy { tax_method, ..vietnam() };
        let free = Discount::percent(Ratio::ONE).unwrap();
        let total = policy.total(&lines, &[free]).unwrap();
        assert_eq!(parts(total.taxed), (0, 0, 0));
        assert_eq!(minors(&total.discounts), [100_000]);
        assert_eq!(total.rates.len(), 2);
    }
}

#[test]
fn don_khong_hop_le() {
    let policy = vietnam();
    assert_eq!(policy.total(&[], &[]), Err(MoneyError::EmptyOrder));
    let mixed = [line(vnd(5), "8%"), line(vnd(-5), "8%")];
    assert_eq!(policy.total(&mixed, &[]), Err(MoneyError::MixedSigns));
    let foreign = [line(vnd(5), "8%"), line(usd(5), "8%")];
    assert!(matches!(policy.total(&foreign, &[]), Err(MoneyError::CurrencyMismatch { .. })));
    let discount = [Discount::amount(usd(1)).unwrap()];
    let one = [line(vnd(5), "8%")];
    assert!(matches!(policy.total(&one, &discount), Err(MoneyError::CurrencyMismatch { .. })));
    let huge = [line(vnd(i64::MAX), "8%"), line(vnd(1), "8%")];
    assert_eq!(policy.total(&huge, &[]), Err(MoneyError::Overflow));
    assert_eq!(policy.total(&[line(vnd(i64::MIN), "8%")], &[]), Err(MoneyError::Overflow));
    let on_top = Policy { prices: PriceBasis::TaxExcluded, ..policy };
    assert_eq!(on_top.total(&[line(vnd(i64::MAX), "8%")], &[]), Err(MoneyError::Overflow));
}

#[test]
fn lam_tron_tien_mat() {
    let cash = Rounding::to_step(RoundingMode::Down, 500).unwrap();
    let policy = Policy { cash_rounding: cash, ..vietnam() };
    let due = policy.cash_due(vnd(99_900)).unwrap();
    assert_eq!((due.due, due.adjustment), (vnd(99_500), vnd(-400)));
    // Trả lại đúng số đã thu.
    let back = policy.cash_due(vnd(-99_900)).unwrap();
    assert_eq!((back.due, back.adjustment), (vnd(-99_500), vnd(400)));
    // Mặc định Việt Nam: không làm tròn.
    let due = vietnam().cash_due(vnd(99_900)).unwrap();
    assert_eq!((due.due, due.adjustment), (vnd(99_900), vnd(0)));
}
