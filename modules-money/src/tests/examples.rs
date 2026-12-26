//! Các ví dụ trong `docs/MONEY.md`, cùng số thứ tự. Đổi số ở đây thì đổi ở đó (và mục "Thư viện tiền" của `docs/DECISIONS.md`).

use super::*;

fn day(text: &str) -> autoxide_kernel::time::Date {
    text.parse().unwrap()
}

/// Đoạn mã ở mục "Use" của `docs/MONEY.md`.
fn total(taxed_at: autoxide_kernel::time::Timestamp) -> Result<OrderTotals, MoneyError> {
    let rules = RuleBook::vietnam()?;
    let day = rules.day_of(taxed_at);
    let line = Line {
        amount: Money::new(185_000, Currency::VND).times(2)?,
        tax: rules.treatment_on("vat.standard_reducible", day)?,
    };
    let code = Discount::percent("10%".parse()?)?.with_cap(Money::new(50_000, Currency::VND))?;
    rules.policy_on(day)?.total(&[line], &[code])
}

#[test]
fn doan_ma_mau_chay_duoc() {
    let tax = |at: &str| total(at.parse().unwrap()).unwrap().taxed;
    assert_eq!(parts(tax("2026-12-31T16:59:59Z")), (308_333, 24_667, 333_000));
    assert_eq!(parts(tax("2026-12-31T17:00:00Z")), (302_727, 30_273, 333_000));
}

/// Ba dòng của ví dụ 1: 2 bình giữ nhiệt, 1 sách, 3 hộp trà.
fn three_lines(at: &str) -> [Line; 3] {
    let book = RuleBook::vietnam().unwrap();
    let treatment = |category| book.treatment_on(category, day(at)).unwrap();
    [
        Line { amount: vnd(185_000).times(2).unwrap(), tax: treatment("vat.standard_reducible") },
        Line { amount: vnd(99_000), tax: treatment("vat.reduced") },
        Line { amount: vnd(45_500).times(3).unwrap(), tax: treatment("vat.standard_reducible") },
    ]
}

fn code() -> Discount {
    Discount::percent(ratio("10%")).unwrap().with_cap(vnd(50_000)).unwrap()
}

#[test]
fn vi_du_1_hoa_don_ba_dong_hai_muc_thue_mot_ma_giam() {
    let total = vietnam().total(&three_lines("2026-12-31"), &[code()]).unwrap();
    let lines: Vec<_> =
        total.lines.iter().map(|one| (one.discount.minor(), parts(one.taxed))).collect();
    assert_eq!(
        lines,
        [
            (30_553, (314_303, 25_144, 339_447)),
            (8_175, (86_500, 4_325, 90_825)),
            (11_272, (115_952, 9_276, 125_228)),
        ]
    );
    let rates: Vec<_> =
        total.rates.iter().map(|one| (one.tax.to_string(), parts(one.taxed))).collect();
    assert_eq!(
        rates,
        [("5%".to_owned(), (86_500, 4_325, 90_825)), ("8%".to_owned(), (430_255, 34_420, 464_675)),]
    );
    assert_eq!(parts(total.taxed), (516_755, 38_745, 555_500));
    assert_eq!((total.discounts, total.payable), (vec![vnd(50_000)], vnd(555_500)));
}

#[test]
fn vi_du_2_cung_gio_hang_sau_ngay_het_giam_thue() {
    let total = vietnam().total(&three_lines("2027-01-01"), &[code()]).unwrap();
    // Người mua trả như cũ vì giá đã gồm thuế; phần thuế trong đó lớn lên.
    assert_eq!(total.payable, vnd(555_500));
    let ten = total.rates[1];
    assert_eq!(
        (ten.tax.to_string(), parts(ten.taxed)),
        ("10%".to_owned(), (422_432, 42_243, 464_675))
    );
}

#[test]
fn vi_du_3_hoan_tien_la_guong_cua_ban() {
    let sale = vietnam().total(&three_lines("2026-12-31"), &[code()]).unwrap();
    let lines =
        three_lines("2026-12-31").map(|one| Line { amount: one.amount.negated().unwrap(), ..one });
    let refund = vietnam().total(&lines, &[code()]).unwrap();
    assert_eq!(refund.payable, vnd(-555_500));
    assert_eq!(parts(refund.rates[1].taxed), (-430_255, -34_420, -464_675));
    for (sold, returned) in sale.lines.iter().zip(&refund.lines) {
        assert_eq!(returned.taxed.tax(), sold.taxed.tax().negated().unwrap());
    }
    // Trả một trong ba hộp trà: chia số đã ghi của dòng, ba lần trả cộng lại đúng bằng dòng.
    let tea = sale.lines[2].taxed.split(3).unwrap();
    let tea: Vec<_> = tea.into_iter().map(parts).collect();
    assert_eq!(tea, [(38_651, 3_092, 41_743), (38_651, 3_092, 41_743), (38_650, 3_092, 41_742)]);
}

#[test]
fn vi_du_4_thue_theo_muc_va_theo_dong() {
    let lines = [line(vnd(3_333), "8%"); 3];
    let on_top = Policy { prices: PriceBasis::TaxExcluded, ..vietnam() };
    let per_rate = on_top.total(&lines, &[]).unwrap();
    assert_eq!(parts(per_rate.taxed), (9_999, 800, 10_799));
    let tax: Vec<i64> = per_rate.lines.iter().map(|one| one.taxed.tax().minor()).collect();
    assert_eq!(tax, [267, 267, 266]);
    let per_line = on_top.with_tax_method(TaxMethod::PerLine);
    assert_eq!(parts(per_line.total(&lines, &[]).unwrap().taxed), (9_999, 801, 10_800));

    // Giá đã gồm thuế: tổng phải trả như nhau, chỉ khác phần thuế.
    let lines = [line(vnd(10_000), "8%"); 3];
    let per_rate = vietnam().total(&lines, &[]).unwrap();
    assert_eq!(parts(per_rate.taxed), (27_778, 2_222, 30_000));
    let per_line = vietnam().with_tax_method(TaxMethod::parse("per_line").unwrap());
    assert_eq!(parts(per_line.total(&lines, &[]).unwrap().taxed), (27_777, 2_223, 30_000));
}

#[test]
fn vi_du_5_giam_truoc_hay_sau_thue() {
    let lines = [line(vnd(108_000), "8%")];
    let off = Discount::amount(vnd(20_000)).unwrap();
    let before = vietnam().total(&lines, std::slice::from_ref(&off)).unwrap();
    assert_eq!((parts(before.taxed), before.payable.minor()), ((81_481, 6_519, 88_000), 88_000));
    let after = vietnam().total(&lines, &[off.with_timing(DiscountTiming::AfterTax)]).unwrap();
    assert_eq!((parts(after.taxed), after.payable.minor()), ((100_000, 8_000, 108_000), 88_000));
    assert_eq!((after.discount_after_tax, after.lines[0].discount), (vnd(20_000), vnd(0)));
}

#[test]
fn vi_du_6_chia_gia_combo_ve_tung_mon() {
    // Combo 299.000 gồm ba món giá lẻ 150.000 (8%), 120.000 (5%), 80.000 (8%).
    let shares = vnd(299_000).allocate(&[150_000, 120_000, 80_000]).unwrap();
    assert_eq!(minors(&shares), [128_143, 102_514, 68_343]);
    let lines = [line(shares[0], "8%"), line(shares[1], "5%"), line(shares[2], "8%")];
    let total = vietnam().total(&lines, &[]).unwrap();
    assert_eq!(parts(total.rates[0].taxed), (97_632, 4_882, 102_514));
    assert_eq!(parts(total.rates[1].taxed), (181_931, 14_555, 196_486));
    assert_eq!(total.payable, vnd(299_000));
}

#[test]
fn vi_du_7_gia_theo_don_vi() {
    let half_up = RoundingMode::HalfUp;
    // Lốc 6 × 330 ml giá 45.000: mỗi lít.
    assert_eq!(unit_price(vnd(45_000), 1_980, 1_000, half_up), Ok(vnd(22_727)));
    // 1.235 g thịt, 189.000 một kg.
    assert_eq!(price_of_quantity(vnd(189_000), 1_000, 1_235, half_up), Ok(vnd(233_415)));
}

#[test]
fn vi_du_8_quy_doi_tien_te() {
    let rate = ExchangeRate::new(Currency::USD, Currency::VND, ratio("26345.5")).unwrap();
    assert_eq!(rate.convert(usd(1_999), RoundingMode::HalfUp), Ok(vnd(526_647)));
    let thousand = Rounding::to_step(RoundingMode::Up, 1_000).unwrap();
    assert_eq!(rate.convert(usd(1_999), thousand), Ok(vnd(527_000)));
}
