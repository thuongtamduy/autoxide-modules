use autoxide_kernel::currency::Currency;

use crate::ratio::gcd;
use crate::rounding::divide;
use crate::{Money, MoneyError, Ratio, Rounding};

/// A rate the caller got from its source: how many whole units of `to` one whole unit of `from` buys
/// (1 USD = 26345.5 VND). The library knows no rates and asks nobody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExchangeRate {
    from: Currency,
    to: Currency,
    rate: Ratio,
}

impl ExchangeRate {
    /// The rate is per whole unit (dollar, dong), as banks publish it, not per cent.
    pub fn new(from: Currency, to: Currency, rate: Ratio) -> Result<ExchangeRate, MoneyError> {
        if from == to || rate == Ratio::ZERO {
            return Err(MoneyError::InvalidExchangeRate);
        }
        Ok(ExchangeRate { from, to, rate })
    }

    pub fn from(self) -> Currency {
        self.from
    }

    pub fn to(self) -> Currency {
        self.to
    }

    pub fn rate(self) -> Ratio {
        self.rate
    }

    /// The exact opposite direction. A bank buys and sells at different rates: use this only when one rate serves both.
    pub fn inverse(self) -> Result<ExchangeRate, MoneyError> {
        Ok(ExchangeRate { from: self.to, to: self.from, rate: self.rate.inverse()? })
    }

    /// Converts, rounded to the smallest unit of `to` (or to a step of it).
    pub fn convert(
        self,
        amount: Money,
        rounding: impl Into<Rounding>,
    ) -> Result<Money, MoneyError> {
        Money::zero(self.from).same_currency(amount)?;
        // Tiền tệ có 0–4 chữ số lẻ, nên hai luỹ thừa này tối đa 10^4. Rút gọn trước để tích dưới đây còn vừa i128.
        let to_scale = 10_i64.pow(u32::from(self.to.minor_units()));
        let from_scale = 10_i64.pow(u32::from(self.from.minor_units()));
        let common = gcd(to_scale, from_scale);
        let (to_scale, from_scale) = (to_scale / common, from_scale / common);
        let numerator = (i128::from(amount.minor()) * i128::from(self.rate.numerator()))
            .checked_mul(i128::from(to_scale))
            .ok_or(MoneyError::Overflow)?;
        let denominator = i128::from(self.rate.denominator()) * i128::from(from_scale);
        Ok(Money::new(divide(numerator, denominator, rounding.into())?, self.to))
    }
}
