use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer};

use crate::MoneyError;

/// An exact fraction, zero or more: a tax rate, a percentage, a weight in kilograms, an exchange rate. Always in lowest
/// terms, so `8%` and `0.08` are equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ratio {
    numerator: i64,
    denominator: i64,
}

impl Ratio {
    pub const ZERO: Ratio = Ratio { numerator: 0, denominator: 1 };
    pub const ONE: Ratio = Ratio { numerator: 1, denominator: 1 };

    /// `numerator / denominator`; the numerator must not be negative, the denominator must be positive.
    pub fn new(numerator: i64, denominator: i64) -> Result<Ratio, MoneyError> {
        if numerator < 0 || denominator < 1 {
            return Err(MoneyError::InvalidRatio);
        }
        let divisor = gcd(numerator, denominator);
        Ok(Ratio { numerator: numerator / divisor, denominator: denominator / divisor })
    }

    /// Whole percent: `percent(8)` is 8%.
    pub fn percent(value: i64) -> Result<Ratio, MoneyError> {
        Ratio::new(value, 100)
    }

    /// Parts per ten thousand (basis points): `per_ten_thousand(825)` is 8.25%.
    pub fn per_ten_thousand(value: i64) -> Result<Ratio, MoneyError> {
        Ratio::new(value, 10_000)
    }

    pub fn numerator(self) -> i64 {
        self.numerator
    }

    pub fn denominator(self) -> i64 {
        self.denominator
    }

    /// `1 / self`. Zero has none.
    pub fn inverse(self) -> Result<Ratio, MoneyError> {
        Ratio::new(self.denominator, self.numerator)
    }
}

pub(crate) fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

impl Ord for Ratio {
    fn cmp(&self, other: &Self) -> Ordering {
        // Tích hai số i64 luôn vừa i128.
        let left = i128::from(self.numerator) * i128::from(other.denominator);
        let right = i128::from(other.numerator) * i128::from(self.denominator);
        left.cmp(&right)
    }
}

impl PartialOrd for Ratio {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `n/d` in lowest terms, which [`Ratio::from_str`] reads back.
impl fmt::Display for Ratio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.numerator, self.denominator)
    }
}

/// Reads `8%`, `8.875%`, `0.08`, `26345.5` or `1/3`, exactly: the text never becomes a float. At most 18 decimal
/// places (16 with `%`).
impl FromStr for Ratio {
    type Err = MoneyError;

    fn from_str(text: &str) -> Result<Ratio, MoneyError> {
        if let Some((numerator, denominator)) = text.split_once('/') {
            return Ratio::new(digits(numerator)?, digits(denominator)?);
        }
        let (number, percent) = match text.strip_suffix('%') {
            Some(number) => (number, 2),
            None => (text, 0),
        };
        let (whole, fraction) = match number.split_once('.') {
            Some((_, "")) => return Err(MoneyError::InvalidRatio),
            Some(parts) => parts,
            None => (number, ""),
        };
        digits(whole)?;
        let places = u32::try_from(fraction.len()).map_err(|_| MoneyError::InvalidRatio)? + percent;
        let denominator = 10_i64.checked_pow(places).ok_or(MoneyError::InvalidRatio)?;
        Ratio::new(digits(&format!("{whole}{fraction}"))?, denominator)
    }
}

/// Chỉ nhận chữ số: `i64::from_str` nhận cả dấu `+` và `-`.
fn digits(text: &str) -> Result<i64, MoneyError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(MoneyError::InvalidRatio);
    }
    text.parse().map_err(|_| MoneyError::InvalidRatio)
}

impl<'de> Deserialize<'de> for Ratio {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(serde::de::Error::custom)
    }
}
