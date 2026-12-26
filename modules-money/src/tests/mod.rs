//! Test của thư viện tiền. `examples` là các ví dụ trong `docs/MONEY.md`; `properties` thử trên số ngẫu nhiên và số biên.

use autoxide_kernel::currency::Currency;

use crate::*;

mod basics;
mod examples;
mod orders;
mod properties;
mod random;
mod rules;

const MODES: [RoundingMode; 4] =
    [RoundingMode::HalfUp, RoundingMode::HalfEven, RoundingMode::Down, RoundingMode::Up];

fn vnd(minor: i64) -> Money {
    Money::new(minor, Currency::VND)
}

fn usd(minor: i64) -> Money {
    Money::new(minor, Currency::USD)
}

fn kwd(minor: i64) -> Money {
    Money::new(minor, Currency::parse("KWD").unwrap())
}

fn ratio(text: &str) -> Ratio {
    text.parse().unwrap()
}

fn line(amount: Money, tax: &str) -> Line {
    Line { amount, tax: tax.parse().unwrap() }
}

fn minors(amounts: &[Money]) -> Vec<i64> {
    amounts.iter().map(|amount| amount.minor()).collect()
}

/// (chưa thuế, thuế, gồm thuế)
fn parts(taxed: Taxed) -> (i64, i64, i64) {
    (taxed.net().minor(), taxed.tax().minor(), taxed.gross().minor())
}

/// Bộ quy tắc mặc định của Việt Nam.
fn vietnam() -> Policy {
    RuleBook::vietnam().unwrap().policy_on("2026-12-26".parse().unwrap()).unwrap()
}
