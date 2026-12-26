use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer};

use crate::rounding::divide;
use crate::{Money, MoneyError, Ratio, RoundingMode};

/// How a line is taxed. Three ways to have no tax that an invoice shows apart, because the seller's input tax differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaxTreatment {
    /// Outside the tax (`không chịu thuế`, `KCT` on an invoice).
    NotSubject,
    /// Taxable, but the seller neither declares nor pays (`không kê khai, tính nộp thuế`, `KKKNT` on an invoice).
    NotDeclared,
    /// Taxed at this rate, 0% included.
    Rate(Ratio),
}

impl TaxTreatment {
    /// The rate to compute with; zero when there is none.
    pub fn rate(self) -> Ratio {
        match self {
            TaxTreatment::NotSubject | TaxTreatment::NotDeclared => Ratio::ZERO,
            TaxTreatment::Rate(rate) => rate,
        }
    }
}

/// Not subject, then not declared, then by rate.
impl Ord for TaxTreatment {
    fn cmp(&self, other: &Self) -> Ordering {
        let key = |one: &Self| match one {
            TaxTreatment::NotSubject => (0, Ratio::ZERO),
            TaxTreatment::NotDeclared => (1, Ratio::ZERO),
            TaxTreatment::Rate(rate) => (2, *rate),
        };
        key(self).cmp(&key(other))
    }
}

impl PartialOrd for TaxTreatment {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `not_subject`, `not_declared` or a rate (`8%`, `1/3`), the form the rule data uses. A bare number is refused: `8` would
/// be 800%.
impl FromStr for TaxTreatment {
    type Err = MoneyError;

    fn from_str(text: &str) -> Result<Self, MoneyError> {
        match text {
            "not_subject" => Ok(TaxTreatment::NotSubject),
            "not_declared" => Ok(TaxTreatment::NotDeclared),
            _ if text.ends_with('%') || text.contains('/') => text.parse().map(TaxTreatment::Rate),
            _ => Err(MoneyError::InvalidRatio),
        }
    }
}

impl fmt::Display for TaxTreatment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rate = match self {
            TaxTreatment::NotSubject => return f.write_str("not_subject"),
            TaxTreatment::NotDeclared => return f.write_str("not_declared"),
            TaxTreatment::Rate(rate) => rate,
        };
        // Ba chữ số lẻ của phần trăm là đủ cho mọi mức thuế đã gặp; mức khác thì viết phân số, không làm tròn.
        let thousandths = i128::from(rate.numerator()) * 100_000;
        let denominator = i128::from(rate.denominator());
        if thousandths % denominator != 0 {
            return write!(f, "{rate}");
        }
        let thousandths = thousandths / denominator;
        let text = format!("{}.{:03}", thousandths / 1000, thousandths % 1000);
        write!(f, "{}%", text.trim_end_matches('0').trim_end_matches('.'))
    }
}

impl<'de> Deserialize<'de> for TaxTreatment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(serde::de::Error::custom)
    }
}

/// One amount before tax, its tax, and the amount with tax. `net + tax = gross` always holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Taxed {
    net: Money,
    tax: Money,
    gross: Money,
}

impl Taxed {
    /// From a price before tax: `tax` is `net × rate` rounded, `gross` is their sum.
    ///
    /// The mode has no step: tax is rounded to one smallest unit, so it can never exceed the amount it is part of.
    pub fn from_net(net: Money, rate: Ratio, mode: RoundingMode) -> Result<Taxed, MoneyError> {
        let tax = net.times_ratio(rate, mode)?;
        Ok(Taxed { net, tax, gross: net.plus(tax)? })
    }

    /// From a price that includes tax: `net` is `gross / (1 + rate)` rounded, `tax` is the rest. The price the buyer
    /// sees never changes.
    ///
    /// Rounding `net` up or down therefore moves the tax the other way.
    pub fn from_gross(gross: Money, rate: Ratio, mode: RoundingMode) -> Result<Taxed, MoneyError> {
        let one = i128::from(rate.denominator());
        let with_tax = one + i128::from(rate.numerator());
        // Không tràn: |gross| ≤ 2^63 và mẫu số < 2^63.
        let net = divide(i128::from(gross.minor()) * one, with_tax, mode.into())?;
        let net = Money::new(net, gross.currency());
        Ok(Taxed { net, tax: gross.minus(net)?, gross })
    }

    /// From the two numbers a document stored: the amount before tax and its tax. Nothing is computed again; use it to
    /// [`split`](Self::split) what was sold.
    pub fn from_parts(net: Money, tax: Money) -> Result<Taxed, MoneyError> {
        Ok(Taxed { net, tax, gross: net.plus(tax)? })
    }

    /// Splits into equal parts that each still satisfy `net + tax = gross`, for returning a line piece by piece.
    ///
    /// The price with tax and the tax are split, the rest is the amount before tax. Splitting the three numbers one by one
    /// would leave parts that do not add up.
    pub fn split(self, parts: usize) -> Result<Vec<Taxed>, MoneyError> {
        let gross = self.gross.split(parts)?;
        let tax = self.tax.split(parts)?;
        gross
            .into_iter()
            .zip(tax)
            .map(|(gross, tax)| Ok(Taxed { net: gross.minus(tax)?, tax, gross }))
            .collect()
    }

    pub fn net(self) -> Money {
        self.net
    }

    pub fn tax(self) -> Money {
        self.tax
    }

    pub fn gross(self) -> Money {
        self.gross
    }

    pub(crate) fn negated(self) -> Result<Taxed, MoneyError> {
        Ok(Taxed {
            net: self.net.negated()?,
            tax: self.tax.negated()?,
            gross: self.gross.negated()?,
        })
    }
}
