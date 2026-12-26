use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer};

use crate::rounding::divide;
use crate::{Money, MoneyError, Ratio, RoundingMode};

/// How a line is taxed. "Not subject to tax" is not a rate of 0%: an invoice shows them apart, and only 0% lets the
/// seller deduct input tax.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaxTreatment {
    /// Outside the tax (`không chịu thuế`).
    NotSubject,
    /// Taxed at this rate, 0% included.
    Rate(Ratio),
}

impl TaxTreatment {
    /// The rate to compute with; zero when not subject.
    pub fn rate(self) -> Ratio {
        match self {
            TaxTreatment::NotSubject => Ratio::ZERO,
            TaxTreatment::Rate(rate) => rate,
        }
    }
}

/// Not subject first, then by rate.
impl Ord for TaxTreatment {
    fn cmp(&self, other: &Self) -> Ordering {
        let key = |one: &Self| (matches!(one, TaxTreatment::Rate(_)), one.rate());
        key(self).cmp(&key(other))
    }
}

impl PartialOrd for TaxTreatment {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `not_subject` or a rate (`8%`), the form the rule data uses.
impl FromStr for TaxTreatment {
    type Err = MoneyError;

    fn from_str(text: &str) -> Result<Self, MoneyError> {
        if text == "not_subject" {
            return Ok(TaxTreatment::NotSubject);
        }
        text.parse().map(TaxTreatment::Rate)
    }
}

impl fmt::Display for TaxTreatment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let TaxTreatment::Rate(rate) = self else { return f.write_str("not_subject") };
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

    /// Từ hai số đã biết là một phần của nhau (phân bổ thuế xuống dòng).
    pub(crate) fn from_parts(net: Money, tax: Money) -> Result<Taxed, MoneyError> {
        Ok(Taxed { net, tax, gross: net.plus(tax)? })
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
