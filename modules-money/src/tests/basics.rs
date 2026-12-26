use super::*;

const TOP: i64 = i64::MAX;
const BOTTOM: i64 = i64::MIN;

#[test]
fn bon_cach_lam_tron_doi_xung_qua_so_khong() {
    // (tử số trên 10, nửa lên, nửa chẵn, xuống, lên)
    let table = [
        (0, 0, 0, 0, 0),
        (1, 0, 0, 0, 1),
        (5, 1, 0, 0, 1),
        (9, 1, 1, 0, 1),
        (10, 1, 1, 1, 1),
        (15, 2, 2, 1, 2),
        (24, 2, 2, 2, 3),
        (25, 3, 2, 2, 3),
        (26, 3, 3, 2, 3),
        (35, 4, 4, 3, 4),
    ];
    for (tenths, half_up, half_even, down, up) in table {
        for (mode, expected) in MODES.into_iter().zip([half_up, half_even, down, up]) {
            let round = |minor| vnd(minor).times_ratio(ratio("0.1"), mode).unwrap().minor();
            assert_eq!(round(tenths), expected, "{tenths}/10 {mode:?}");
            assert_eq!(round(-tenths), -expected, "-{tenths}/10 {mode:?}");
        }
    }
}

#[test]
fn lam_tron_toi_buoc() {
    // (số tiền, bước, nửa lên, nửa chẵn, xuống, lên)
    let table = [
        (12_345, 100, 12_300, 12_300, 12_300, 12_400),
        (12_350, 100, 12_400, 12_400, 12_300, 12_400),
        (12_250, 100, 12_300, 12_200, 12_200, 12_300),
        (12_250, 500, 12_500, 12_000, 12_000, 12_500),
        (12_750, 500, 13_000, 13_000, 12_500, 13_000),
        (499, 1000, 0, 0, 0, 1000),
        (12_000, 500, 12_000, 12_000, 12_000, 12_000),
    ];
    for (amount, step, half_up, half_even, down, up) in table {
        for (mode, expected) in MODES.into_iter().zip([half_up, half_even, down, up]) {
            let rounding = Rounding::to_step(mode, step).unwrap();
            assert_eq!((rounding.mode(), rounding.step()), (mode, step));
            assert_eq!(vnd(amount).rounded(rounding), Ok(vnd(expected)), "{amount} {rounding:?}");
            assert_eq!(vnd(-amount).rounded(rounding), Ok(vnd(-expected)), "-{amount}");
        }
    }
    for step in [0, -1, BOTTOM] {
        assert_eq!(Rounding::to_step(RoundingMode::Down, step), Err(MoneyError::InvalidStep));
    }
}

#[test]
fn lam_tron_mot_lan_khong_lam_tron_hai_lan() {
    // 0,45 về bước 1: làm tròn một lần ra 0. Làm tròn 0,45 → 0,5 → 1 là lỗi hay gặp.
    assert_eq!(vnd(45).times_ratio(ratio("0.01"), RoundingMode::HalfUp), Ok(vnd(0)));
    // 1.449,6 về bước 100: qua số nguyên trước thì thành 1.450 rồi 1.500.
    let hundred = Rounding::to_step(RoundingMode::HalfUp, 100).unwrap();
    assert_eq!(vnd(14_496).times_ratio(ratio("0.1"), hundred), Ok(vnd(1_400)));
}

#[test]
fn cong_tru_so_sanh_chi_cung_tien_te() {
    assert_eq!(vnd(5).plus(vnd(-7)), Ok(vnd(-2)));
    assert_eq!(vnd(5).minus(vnd(7)), Ok(vnd(-2)));
    assert_eq!(vnd(5).compare(vnd(7)), Ok(std::cmp::Ordering::Less));
    assert_eq!(vnd(5).negated(), Ok(vnd(-5)));
    assert_eq!(vnd(-5).times(3), Ok(vnd(-15)));
    assert!(vnd(0).is_zero() && !vnd(0).is_negative() && vnd(-1).is_negative());
    let mismatch = MoneyError::CurrencyMismatch { expected: Currency::VND, found: Currency::USD };
    assert_eq!(vnd(5).plus(usd(5)), Err(mismatch.clone()));
    assert_eq!(vnd(5).minus(usd(5)), Err(mismatch.clone()));
    assert_eq!(vnd(5).compare(usd(5)), Err(mismatch.clone()));
    assert_eq!(Money::sum(Currency::VND, [vnd(1), usd(1)]), Err(mismatch));
    assert_ne!(vnd(5), usd(5));
    assert_eq!(format!("{:?}", usd(150)), "150 USD (minor units)");
}

#[test]
fn tran_thi_bao_loi() {
    let overflow = Err(MoneyError::Overflow);
    assert_eq!(vnd(TOP).plus(vnd(1)), overflow);
    assert_eq!(vnd(BOTTOM).minus(vnd(1)), overflow);
    assert_eq!(vnd(BOTTOM).negated(), overflow);
    assert_eq!(vnd(BOTTOM).times(-1), overflow);
    assert_eq!(vnd(TOP).times(2), overflow);
    assert_eq!(vnd(TOP).times_ratio(ratio("1.01"), RoundingMode::Down), overflow);
    assert_eq!(vnd(TOP).rounded(Rounding::to_step(RoundingMode::Up, 10).unwrap()), overflow);
    assert_eq!(
        vnd(TOP).rounded(Rounding::to_step(RoundingMode::Down, 10).unwrap()),
        Ok(vnd(TOP - 7))
    );
    assert_eq!(Money::sum(Currency::VND, [vnd(TOP), vnd(1)]), overflow);
    // Tổng tạm quá lớn nhưng tổng cuối vừa.
    assert_eq!(Money::sum(Currency::VND, [vnd(TOP), vnd(TOP), vnd(-TOP)]), Ok(vnd(TOP)));
    assert_eq!(Money::sum(Currency::VND, []), Ok(vnd(0)));
    // Sát biên mà vừa thì phải ra đúng.
    let widest = Ratio::new(TOP, TOP - 1).unwrap();
    assert_eq!(vnd(TOP - 1).times_ratio(widest, RoundingMode::Down), Ok(vnd(TOP)));
    assert_eq!(vnd(BOTTOM).times_ratio(Ratio::ONE, RoundingMode::Up), Ok(vnd(BOTTOM)));
    // Mẫu số nhân bước vượt i128 không thể xảy ra với hai số i64; kết quả vẫn đúng.
    let wide = Rounding::to_step(RoundingMode::HalfUp, TOP).unwrap();
    assert_eq!(vnd(TOP).times_ratio(Ratio::new(1, TOP).unwrap(), wide), Ok(vnd(0)));
}

#[test]
fn doc_ti_le_dung_tung_chu_so() {
    for (text, numerator, denominator) in [
        ("8%", 2, 25),
        ("0.08", 2, 25),
        ("8.875%", 71, 800),
        ("26345.5", 52_691, 2),
        ("1/3", 1, 3),
        ("0%", 0, 1),
        ("100%", 1, 1),
        ("007", 7, 1),
    ] {
        let read = ratio(text);
        assert_eq!((read.numerator(), read.denominator()), (numerator, denominator), "{text}");
        assert_eq!(ratio(&read.to_string()), read);
    }
    for bad in [
        "",
        "%",
        ".",
        ".5",
        "5.",
        "-1",
        "+1",
        " 1",
        "1e3",
        "1,5",
        "1/0",
        "1/-2",
        "1/2/3",
        "8%%",
        "1.2.3",
        "9223372036854775808",
        "0.0000000000000000001",
        "٣",
    ] {
        assert_eq!(bad.parse::<Ratio>(), Err(MoneyError::InvalidRatio), "{bad}");
    }
    assert_eq!(Ratio::percent(8), Ok(ratio("8%")));
    assert_eq!(Ratio::per_ten_thousand(825), Ok(ratio("8.25%")));
    assert_eq!(Ratio::new(-1, 2), Err(MoneyError::InvalidRatio));
    assert_eq!(Ratio::new(1, 0), Err(MoneyError::InvalidRatio));
    assert_eq!(Ratio::ZERO.inverse(), Err(MoneyError::InvalidRatio));
    assert!(ratio("1/3") < ratio("0.34") && ratio("8%") > ratio("5%"));
}

#[test]
fn chia_khong_mat_dong_nao() {
    assert_eq!(minors(&vnd(100).split(3).unwrap()), [34, 33, 33]);
    assert_eq!(minors(&vnd(-100).split(3).unwrap()), [-34, -33, -33]);
    assert_eq!(minors(&vnd(2).split(4).unwrap()), [1, 1, 0, 0]);
    // Phần dư lớn nhất: 10 theo 1:1:4 là 1,67 / 1,67 / 6,67, dư bằng nhau thì phần nặng hơn trước, rồi phần đứng trước.
    assert_eq!(minors(&vnd(10).allocate(&[1, 1, 4]).unwrap()), [2, 1, 7]);
    assert_eq!(minors(&vnd(5).allocate(&[0, 3, 0, 7]).unwrap()), [0, 1, 0, 4]);
    assert_eq!(minors(&vnd(0).allocate(&[1, 2]).unwrap()), [0, 0]);
    assert_eq!(minors(&vnd(BOTTOM).allocate(&[1]).unwrap()), [BOTTOM]);
    assert_eq!(minors(&vnd(TOP).allocate(&[TOP, TOP]).unwrap()), [TOP / 2 + 1, TOP / 2]);
    let bad = Err(MoneyError::InvalidParts);
    assert_eq!(vnd(1).split(0), bad);
    assert_eq!(vnd(1).split(MAX_PARTS + 1), bad);
    assert_eq!(vnd(1).allocate(&[]), bad);
    assert_eq!(vnd(1).allocate(&[0, 0]), bad);
    assert_eq!(vnd(1).allocate(&[1, -1]), bad);
    assert_eq!(vnd(1).split(MAX_PARTS).unwrap().len(), MAX_PARTS);
}

#[test]
fn thue_hai_chieu() {
    let half_up = RoundingMode::HalfUp;
    // Ba tiền tệ 0, 2, 3 chữ số lẻ: thư viện chỉ thấy đơn vị nhỏ nhất.
    for of in [vnd as fn(i64) -> Money, usd, kwd] {
        let sale = Taxed::from_net(of(99_999), ratio("8%"), half_up).unwrap();
        assert_eq!(parts(sale), (99_999, 8_000, 107_999));
        let sale = Taxed::from_gross(of(100_000), ratio("8%"), half_up).unwrap();
        assert_eq!(parts(sale), (92_593, 7_407, 100_000));
        let refund = Taxed::from_gross(of(-100_000), ratio("8%"), half_up).unwrap();
        assert_eq!(parts(refund), (-92_593, -7_407, -100_000));
        assert_eq!(refund.gross().currency(), of(0).currency());
    }
    // Chọn hướng: xuống thì chưa thuế nhỏ đi và thuế lớn lên.
    let gross = |mode| parts(Taxed::from_gross(vnd(100_000), ratio("8%"), mode).unwrap());
    assert_eq!(gross(RoundingMode::Down), (92_592, 7_408, 100_000));
    assert_eq!(gross(RoundingMode::Up), (92_593, 7_407, 100_000));
    let zero = Taxed::from_gross(vnd(100), Ratio::ZERO, RoundingMode::Up).unwrap();
    assert_eq!(parts(zero), (100, 0, 100));
    let all = Taxed::from_gross(vnd(TOP), Ratio::new(TOP, 1).unwrap(), half_up).unwrap();
    assert_eq!(parts(all), (1, TOP - 1, TOP));
    assert_eq!(Taxed::from_net(vnd(TOP), ratio("5%"), half_up), Err(MoneyError::Overflow));
}

#[test]
fn chia_mot_dong_da_tinh_thue() {
    // Chia riêng từng số thì món thứ hai ra 309 + 25 ≠ 333.
    let line = Taxed::from_gross(vnd(1_000), ratio("8%"), RoundingMode::HalfUp).unwrap();
    let pieces: Vec<_> = line.split(3).unwrap().into_iter().map(parts).collect();
    assert_eq!(pieces, [(309, 25, 334), (308, 25, 333), (309, 24, 333)]);
    assert_eq!(line.split(0), Err(MoneyError::InvalidParts));
}

#[test]
fn doc_va_viet_muc_thue() {
    for text in ["not_subject", "not_declared", "0%", "5%", "8%", "10%", "8.875%", "1/3"] {
        assert_eq!(text.parse::<TaxTreatment>().unwrap().to_string(), text);
    }
    // Không chịu thuế khác thuế suất 0%, dù tiền thuế bằng nhau.
    let (outside, zero) = (TaxTreatment::NotSubject, TaxTreatment::Rate(Ratio::ZERO));
    assert_ne!(outside, zero);
    assert!(outside < zero && zero < TaxTreatment::Rate(ratio("5%")));
    assert_eq!(outside.rate(), Ratio::ZERO);
    let undeclared = TaxTreatment::NotDeclared;
    assert!(outside < undeclared && undeclared < zero && undeclared.rate() == Ratio::ZERO);
    // Quên dấu phần trăm thì từ chối, không hiểu là 800%.
    for bad in ["8", "0.08", "", "kct"] {
        assert_eq!(bad.parse::<TaxTreatment>(), Err(MoneyError::InvalidRatio), "{bad}");
    }
}

#[test]
fn giam_gia_co_tran_va_khong_qua_gia() {
    let half_up = RoundingMode::HalfUp;
    let ten = Discount::percent(ratio("10%")).unwrap();
    assert_eq!(ten.off(vnd(99_995), half_up), Ok(vnd(10_000)));
    assert_eq!(ten.off(vnd(-99_995), half_up), Ok(vnd(-10_000)));
    let capped = ten.clone().with_cap(vnd(5_000)).unwrap();
    assert_eq!(capped.off(vnd(99_995), half_up), Ok(vnd(5_000)));
    assert_eq!(capped.off(vnd(40_000), half_up), Ok(vnd(4_000)));
    let fixed = Discount::amount(vnd(50_000)).unwrap();
    assert_eq!(fixed.off(vnd(30_000), half_up), Ok(vnd(30_000)));
    assert_eq!(fixed.off(vnd(0), half_up), Ok(vnd(0)));
    // Làm tròn lên tới bước cũng không được quá giá.
    let step = Rounding::to_step(RoundingMode::Up, 1_000).unwrap();
    assert_eq!(ten.off(vnd(300), step), Ok(vnd(300)));
    let bad = Err(MoneyError::InvalidDiscount);
    assert_eq!(Discount::percent(ratio("100.01%")), bad);
    assert_eq!(Discount::amount(vnd(-1)), bad);
    assert_eq!(ten.clone().with_cap(vnd(-1)), bad);
    assert!(matches!(fixed.off(usd(1), half_up), Err(MoneyError::CurrencyMismatch { .. })));
    let foreign_cap = ten.with_cap(usd(1)).unwrap();
    assert!(matches!(foreign_cap.off(vnd(1), half_up), Err(MoneyError::CurrencyMismatch { .. })));
}

#[test]
fn gia_theo_don_vi_va_theo_can() {
    let half_up = RoundingMode::HalfUp;
    assert_eq!(unit_price(usd(1_299), 340, 100, half_up), Ok(usd(382)));
    assert_eq!(unit_price(vnd(0), 340, 100, half_up), Ok(vnd(0)));
    // Hàng thật đắt nhất và gói lớn nhất của `catalog` vẫn tính được.
    assert_eq!(
        unit_price(vnd(999_999_999_999_999), 1, 1_000, half_up),
        Ok(vnd(999_999_999_999_999_000))
    );
    let bad = Err(MoneyError::InvalidQuantity);
    assert_eq!(unit_price(vnd(1), 0, 1, half_up), bad);
    assert_eq!(unit_price(vnd(1), 1, 0, half_up), bad);
    assert_eq!(price_of_quantity(vnd(1), 0, 1, half_up), bad);
    assert_eq!(price_of_quantity(vnd(1), 1, -1, half_up), bad);
    assert_eq!(price_of_quantity(vnd(1), 1_000, 0, half_up), Ok(vnd(0)));
}

#[test]
fn quy_doi_giua_so_chu_so_le_khac_nhau() {
    let half_up = RoundingMode::HalfUp;
    let kwd_code = kwd(0).currency();
    let rate = |from, to, text: &str| ExchangeRate::new(from, to, ratio(text)).unwrap();
    // 2 → 0 chữ số lẻ, 0 → 2, 3 → 0, 2 → 3.
    let dollar = rate(Currency::USD, Currency::VND, "26345.5");
    assert_eq!(dollar.convert(usd(1_999), half_up), Ok(vnd(526_647)));
    assert_eq!(dollar.convert(usd(-1_999), half_up), Ok(vnd(-526_647)));
    assert_eq!(dollar.inverse().unwrap().convert(vnd(526_647), half_up), Ok(usd(1_999)));
    assert_eq!(rate(kwd_code, Currency::VND, "85000").convert(kwd(1), half_up), Ok(vnd(85)));
    assert_eq!(rate(Currency::USD, kwd_code, "0.3075").convert(usd(100), half_up), Ok(kwd(308)));
    assert_eq!(
        (dollar.from(), dollar.to(), dollar.rate()),
        (Currency::USD, Currency::VND, ratio("26345.5"))
    );
    let bad = Err(MoneyError::InvalidExchangeRate);
    assert_eq!(ExchangeRate::new(Currency::USD, Currency::USD, Ratio::ONE), bad);
    assert_eq!(ExchangeRate::new(Currency::USD, Currency::VND, Ratio::ZERO), bad);
    assert!(matches!(dollar.convert(vnd(1), half_up), Err(MoneyError::CurrencyMismatch { .. })));
    assert_eq!(dollar.convert(usd(TOP), half_up), Err(MoneyError::Overflow));
    let widest =
        ExchangeRate::new(Currency::VND, Currency::USD, Ratio::new(TOP, 1).unwrap()).unwrap();
    assert_eq!(widest.convert(vnd(TOP), half_up), Err(MoneyError::Overflow));
}

#[test]
fn ma_loi_on_dinh() {
    let day = "2026-12-26".parse().unwrap();
    let errors = [
        (
            MoneyError::CurrencyMismatch { expected: Currency::VND, found: Currency::USD },
            "money.currency_mismatch: expected VND, found USD",
        ),
        (MoneyError::Overflow, "money.overflow"),
        (MoneyError::InvalidRatio, "money.invalid_ratio"),
        (MoneyError::InvalidStep, "money.invalid_step"),
        (MoneyError::InvalidQuantity, "money.invalid_quantity"),
        (MoneyError::InvalidParts, "money.invalid_parts"),
        (MoneyError::InvalidDiscount, "money.invalid_discount"),
        (MoneyError::InvalidExchangeRate, "money.invalid_exchange_rate"),
        (MoneyError::EmptyOrder, "money.empty_order"),
        (MoneyError::MixedSigns, "money.mixed_signs"),
        (MoneyError::UnknownLine { index: 3 }, "money.unknown_line: line 3"),
        (MoneyError::NoRule { name: "x".into(), day }, "money.no_rule: `x` on 2026-12-26"),
        (MoneyError::InvalidRules { reason: "y".into() }, "money.invalid_rules: y"),
    ];
    for (error, text) in errors {
        assert_eq!(error.to_string(), text);
        assert!(text.starts_with(error.code()));
    }
}
