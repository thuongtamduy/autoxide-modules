use super::random::{Random, cases};
use super::*;

const LIMIT: i64 = 999_999_999_999_999;

fn any_rate(random: &mut Random) -> Ratio {
    let common = ["0%", "5%", "8%", "10%", "8.875%", "1/3", "100%"];
    if random.between(0, 1) == 0 {
        return ratio(random.one_of(&common));
    }
    Ratio::new(random.between(0, 10_000), random.between(1, 10_000)).unwrap()
}

/// Mức thuế tới 100%, khoảng mà cam kết "không lệch quá một đơn vị" áp dụng.
fn tax_rate(random: &mut Random) -> Ratio {
    let denominator = random.between(1, 100_000);
    Ratio::new(random.between(0, denominator), denominator).unwrap()
}

#[test]
fn nhan_ti_le_dung_dinh_nghia_cua_tung_cach_lam_tron() {
    cases(|random| {
        let (amount, step) = (random.between(-LIMIT, LIMIT), random.one_of(&[1, 1, 100, 500, 7]));
        let share = any_rate(random);
        let (n, d) = (i128::from(share.numerator()), i128::from(share.denominator()));
        for mode in MODES {
            let rounding = Rounding::to_step(mode, step).unwrap();
            let result = match vnd(amount).times_ratio(share, rounding) {
                Ok(result) => i128::from(result.minor()),
                Err(error) => {
                    assert_eq!(error, MoneyError::Overflow);
                    assert!(i128::from(amount).abs() * n / d > i128::from(i64::MAX) - 1_000);
                    continue;
                }
            };
            // So trên mẫu số chung: không phép chia nào ở phía kiểm.
            let (exact, got) = (i128::from(amount).abs() * n, result.abs() * d);
            let unit = d * i128::from(step);
            let what = format!("{amount} × {share}, {rounding:?} = {result}");
            assert_eq!(result % i128::from(step), 0, "{what}");
            assert!(result == 0 || (result < 0) == (amount < 0), "{what}");
            let gap = got - exact;
            match mode {
                RoundingMode::Down => assert!(gap <= 0 && -gap < unit, "{what}"),
                RoundingMode::Up => assert!(gap >= 0 && gap < unit, "{what}"),
                RoundingMode::HalfUp => assert!(2 * gap <= unit && -2 * gap < unit, "{what}"),
                RoundingMode::HalfEven => {
                    assert!(2 * gap.abs() <= unit, "{what}");
                    let odd = result / i128::from(step) % 2 != 0;
                    assert!(2 * gap.abs() < unit || !odd, "{what}");
                }
            }
        }
    });
}

#[test]
fn cac_phan_chia_luon_cong_lai_bang_so_goc() {
    cases(|random| {
        let amount = random.between(i64::MIN, i64::MAX);
        let count = random.between(1, 12);
        let weights: Vec<i64> = (0..count).map(|_| random.between(0, i64::MAX)).collect();
        let total: i128 = weights.iter().map(|weight| i128::from(*weight)).sum();
        if total == 0 {
            assert_eq!(vnd(amount).allocate(&weights), Err(MoneyError::InvalidParts));
            return;
        }
        let shares = vnd(amount).allocate(&weights).unwrap();
        assert_eq!(Money::sum(Currency::VND, shares.iter().copied()), Ok(vnd(amount)));
        for (share, weight) in shares.iter().zip(&weights) {
            // Lệch phần chính xác dưới một đơn vị. `f64` không đủ chính xác nên so bằng phần nguyên.
            let exact = u128::from(amount.unsigned_abs()) * u128::from(weight.unsigned_abs());
            let floor = exact / total as u128;
            let got = u128::from(share.minor().unsigned_abs());
            assert!(got == floor || (got == floor + 1 && exact % total as u128 != 0));
            assert!(share.is_zero() || share.is_negative() == (amount < 0));
        }
        // Phần nặng hơn không bao giờ được ít hơn.
        let mut pairs: Vec<_> = weights
            .iter()
            .copied()
            .zip(shares.iter().map(|one| one.minor().unsigned_abs()))
            .collect();
        pairs.sort_unstable();
        assert!(pairs.windows(2).all(|two| two[0].1 <= two[1].1), "{pairs:?}");
        // Đổi thứ tự phần: phần nào vẫn nhận số đó (phần giống hệt nhau thì đổi chỗ cho nhau).
        let mut shuffled = weights.clone();
        random.shuffle(&mut shuffled);
        let again = vnd(amount).allocate(&shuffled).unwrap();
        let mut again: Vec<_> =
            shuffled.into_iter().zip(again.iter().map(|one| one.minor().unsigned_abs())).collect();
        again.sort_unstable();
        assert_eq!(pairs, again);
        // Hoàn tiền là gương.
        if amount != i64::MIN {
            let mirror = vnd(-amount).allocate(&weights).unwrap();
            assert!(mirror.iter().zip(&shares).all(|(a, b)| a.minor() == -b.minor()));
        }
    });
}

#[test]
fn chia_deu_thi_cac_phan_lech_nhau_toi_da_mot() {
    cases(|random| {
        let parts = random.between(1, 40) as usize;
        let shares = vnd(random.between(i64::MIN, i64::MAX)).split(parts).unwrap();
        let sizes: Vec<u64> = shares.iter().map(|one| one.minor().unsigned_abs()).collect();
        assert!(sizes.is_sorted_by(|a, b| a >= b) && sizes[0] - sizes[parts - 1] <= 1);
    });
}

#[test]
fn gom_thue_chua_thue_gom_thue_lech_toi_da_mot_don_vi() {
    use RoundingMode::{Down, HalfEven, HalfUp, Up};
    cases(|random| {
        let (amount, rate) = (vnd(random.between(-LIMIT, LIMIT)), tax_rate(random));
        // Số dương thì xét như cũ, số âm thì đối xứng.
        let sign = amount.minor().signum();
        let there_and_back = |there, back| {
            let net = Taxed::from_gross(amount, rate, there).unwrap().net();
            (Taxed::from_net(net, rate, back).unwrap().gross().minor() - amount.minor()) * sign
        };
        for mode in [HalfUp, HalfEven] {
            assert!(there_and_back(mode, mode).abs() <= 1, "{amount:?} {rate} {mode:?}");
        }
        // Có hướng: chưa thuế làm tròn xuống thì không bao giờ quay lại cao hơn, làm tròn lên thì không bao giờ thấp hơn. Lệch tối
        // đa một khi chiều về làm tròn ngược chiều đi; cùng một hướng hai lần thì tối đa hai.
        assert!((-1..=0).contains(&there_and_back(Down, Up)), "{amount:?} {rate}");
        assert!((0..=1).contains(&there_and_back(Up, Down)), "{amount:?} {rate}");
        assert!((-2..=0).contains(&there_and_back(Down, Down)), "{amount:?} {rate}");
        assert!((0..=2).contains(&there_and_back(Up, Up)), "{amount:?} {rate}");
        // Chiều ngược lại không lệch với hai cách "nửa": giá chưa thuế → gồm thuế → chưa thuế ra đúng số đầu.
        for mode in [HalfUp, HalfEven] {
            let gross = Taxed::from_net(amount, rate, mode).unwrap().gross();
            assert_eq!(Taxed::from_gross(gross, rate, mode).unwrap().net(), amount);
        }
        for mode in MODES {
            for taxed in [
                Taxed::from_net(amount, rate, mode).unwrap(),
                Taxed::from_gross(amount, rate, mode).unwrap(),
            ] {
                assert_eq!(taxed.net().plus(taxed.tax()), Ok(taxed.gross()));
                for part in [taxed.net(), taxed.tax()] {
                    assert!(part.is_zero() || part.is_negative() == (sign < 0), "{taxed:?}");
                }
            }
        }
    });
}

struct Case {
    policy: Policy,
    lines: Vec<Line>,
    discounts: Vec<Discount>,
}

fn any_order(random: &mut Random) -> Case {
    let policy = Policy {
        prices: random.one_of(&[PriceBasis::TaxIncluded, PriceBasis::TaxExcluded]),
        tax_method: random.one_of(&[TaxMethod::PerRate, TaxMethod::PerLine]),
        tax_rounding: random.one_of(&MODES),
        discount_timing: random.one_of(&[DiscountTiming::BeforeTax, DiscountTiming::AfterTax]),
        discount_rounding: Rounding::to_step(random.one_of(&MODES), random.one_of(&[1, 1, 100]))
            .unwrap(),
        cash_rounding: RoundingMode::Down.into(),
    };
    let top = random.one_of(&[10, 1_000, 1_000_000, LIMIT]);
    let lines = (0..random.between(1, 9))
        .map(|_| {
            let amount = vnd(random.between(0, top));
            line(
                amount,
                random.one_of(&["not_subject", "not_declared", "0%", "5%", "8%", "10%", "8.875%"]),
            )
        })
        .collect();
    let discounts = (0..random.between(0, 3))
        .map(|_| {
            let one = if random.between(0, 1) == 0 {
                Discount::percent(Ratio::per_ten_thousand(random.between(0, 10_000)).unwrap())
            } else {
                Discount::amount(vnd(random.between(0, top)))
            };
            let one = one.unwrap();
            match random.between(0, 2) {
                0 => one.with_cap(vnd(random.between(0, top))).unwrap(),
                1 => one.with_timing(DiscountTiming::AfterTax),
                _ => one,
            }
        })
        .collect();
    Case { policy, lines, discounts }
}

/// Đơn này với mọi số tiền đổi dấu. Liệt kê đủ từng trường: thư viện quên đổi dấu trường nào thì phép so đỏ.
fn mirror(total: OrderTotals) -> OrderTotals {
    let minus = |amount: Money| vnd(-amount.minor());
    let taxed = |one: Taxed| Taxed::from_parts(minus(one.net()), minus(one.tax())).unwrap();
    OrderTotals {
        lines: total
            .lines
            .into_iter()
            .map(|one| LineTotals {
                amount: minus(one.amount),
                discount: minus(one.discount),
                tax: one.tax,
                taxed: taxed(one.taxed),
                discount_after_tax: minus(one.discount_after_tax),
                payable: minus(one.payable),
            })
            .collect(),
        rates: total
            .rates
            .into_iter()
            .map(|one| RateTotals { tax: one.tax, taxed: taxed(one.taxed) })
            .collect(),
        discounts: total.discounts.into_iter().map(minus).collect(),
        taxed: taxed(total.taxed),
        discount_after_tax: minus(total.discount_after_tax),
        payable: minus(total.payable),
    }
}

#[test]
fn chia_dong_thi_tung_phan_van_khop() {
    cases(|random| {
        let gross = vnd(random.between(-LIMIT, LIMIT));
        let line = Taxed::from_gross(gross, tax_rate(random), random.one_of(&MODES)).unwrap();
        let pieces = line.split(random.between(1, 12) as usize).unwrap();
        for part in [Taxed::net, Taxed::tax, Taxed::gross] {
            let total = Money::sum(Currency::VND, pieces.iter().map(|one| part(*one)));
            assert_eq!(total, Ok(part(line)));
        }
        for one in pieces {
            assert_eq!(one.net().plus(one.tax()), Ok(one.gross()));
            assert!(one.net().is_zero() || one.net().is_negative() == gross.is_negative());
        }
    });
}

#[test]
fn don_hang_khong_mat_dong_nao() {
    cases(|random| {
        let mut case = any_order(random);
        if random.between(0, 1) == 1 {
            let count = case.lines.len() as i64;
            let some: Vec<usize> = (0..random.between(0, count))
                .map(|_| random.between(0, count - 1) as usize)
                .collect();
            case.discounts =
                case.discounts.into_iter().map(|one| one.on_lines(some.clone())).collect();
        }
        let Case { policy, lines, discounts } = case;
        let total = policy.total(&lines, &discounts).unwrap();
        let sum = |amounts: Vec<Money>| Money::sum(Currency::VND, amounts).unwrap().minor();
        let of = |part: fn(&LineTotals) -> Money| sum(total.lines.iter().map(part).collect());

        // Từng dòng.
        for (given, one) in lines.iter().zip(&total.lines) {
            assert_eq!((given.amount, given.tax), (one.amount, one.tax));
            let after = one.amount.minus(one.discount).unwrap();
            let shown = match policy.prices {
                PriceBasis::TaxIncluded => one.taxed.gross(),
                PriceBasis::TaxExcluded => one.taxed.net(),
            };
            assert_eq!(after, shown);
            assert_eq!(one.taxed.gross().minus(one.discount_after_tax), Ok(one.payable));
            for part in [
                one.discount,
                one.taxed.net(),
                one.taxed.tax(),
                one.discount_after_tax,
                one.payable,
            ] {
                assert!(!part.is_negative(), "{one:?}");
            }
        }
        // Dòng cộng lại = từng mức thuế cộng lại = cả đơn.
        let by_rate =
            |part: fn(Taxed) -> Money| sum(total.rates.iter().map(|one| part(one.taxed)).collect());
        assert_eq!(of(|one| one.taxed.net()), total.taxed.net().minor());
        assert_eq!(of(|one| one.taxed.tax()), total.taxed.tax().minor());
        assert_eq!(by_rate(Taxed::net), total.taxed.net().minor());
        assert_eq!(by_rate(Taxed::tax), total.taxed.tax().minor());
        assert_eq!(by_rate(Taxed::gross), total.taxed.gross().minor());
        assert_eq!(of(|one| one.payable), total.payable.minor());
        // Số đã trừ = giảm trước thuế + giảm sau thuế.
        assert_eq!(
            sum(total.discounts.clone()),
            of(|one| one.discount) + total.discount_after_tax.minor()
        );
        // Giá đã gồm thuế: người mua trả đúng tổng giá trừ giảm giá, thuế không làm lệch đồng nào.
        if policy.prices == PriceBasis::TaxIncluded {
            assert_eq!(total.payable.minor(), of(|one| one.amount) - sum(total.discounts.clone()));
        }
        // Hoàn cả đơn là gương của bán.
        let back: Vec<Line> = lines
            .iter()
            .map(|one| Line { amount: one.amount.negated().unwrap(), ..*one })
            .collect();
        let refund = policy.total(&back, &discounts).unwrap();
        assert_eq!(refund, mirror(total));
    });
}

#[test]
fn thu_tu_dong_khong_doi_tong() {
    cases(|random| {
        let Case { policy, mut lines, discounts } = any_order(random);
        let total = policy.total(&lines, &discounts).unwrap();
        random.shuffle(&mut lines);
        let again = policy.total(&lines, &discounts).unwrap();
        assert_eq!(total.rates, again.rates);
        assert_eq!(total.discounts, again.discounts);
        assert_eq!(total.payable, again.payable);
    });
}

#[test]
fn hai_cach_tinh_thue_lech_nhau_duoi_mot_don_vi_moi_dong() {
    cases(|random| {
        let Case { policy, lines, discounts } = any_order(random);
        let before = discounts.iter().map(|one| one.clone().with_timing(DiscountTiming::BeforeTax));
        let discounts: Vec<Discount> = before.collect();
        let tax = |tax_method| {
            Policy { tax_method, ..policy }.total(&lines, &discounts).unwrap().taxed.tax().minor()
        };
        let gap = (tax(TaxMethod::PerRate) - tax(TaxMethod::PerLine)).abs();
        assert!(gap <= lines.len() as i64, "{gap}");
    });
}

#[test]
fn thue_cua_moi_muc_khop_thue_suat_khi_tinh_theo_muc() {
    cases(|random| {
        let Case { policy, lines, discounts } = any_order(random);
        let policy =
            Policy { tax_method: TaxMethod::PerRate, tax_rounding: RoundingMode::HalfUp, ..policy };
        for one in policy.total(&lines, &discounts).unwrap().rates {
            let expected =
                one.taxed.net().times_ratio(one.tax.rate(), RoundingMode::HalfUp).unwrap();
            let gap = (expected.minor() - one.taxed.tax().minor()).abs();
            let allowed = i64::from(policy.prices == PriceBasis::TaxIncluded);
            assert!(gap <= allowed, "{one:?}");
        }
    });
}

#[test]
fn quy_doi_di_va_ve_lech_duoi_mot_xu() {
    cases(|random| {
        // Một xu mua được từ 1 đồng trở lên: đi về không mất gì.
        let rate = Ratio::new(random.between(100, 10_000_000), 1).unwrap();
        let rate = ExchangeRate::new(Currency::USD, Currency::VND, rate).unwrap();
        let amount = usd(random.between(-1_000_000_000, 1_000_000_000));
        let dong = rate.convert(amount, RoundingMode::HalfUp).unwrap();
        let back = rate.inverse().unwrap().convert(dong, RoundingMode::HalfUp).unwrap();
        assert!((back.minor() - amount.minor()).abs() <= 1);
        assert_eq!(rate.convert(amount.negated().unwrap(), RoundingMode::HalfUp), dong.negated());
    });
}
