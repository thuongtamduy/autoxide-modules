use std::cmp::Ordering;
use std::fmt;

use autoxide_kernel::currency::Currency;

use crate::rounding::divide;
use crate::{MoneyError, Ratio, Rounding};

/// An amount: a whole number of the smallest unit of its currency. Negative for refunds.
///
/// There is no `+`, `-` or `<`: those cannot report two different currencies or an overflow.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Money {
    minor: i64,
    currency: Currency,
}

impl Money {
    /// `minor` smallest units: `new(150, USD)` is 1.50 dollars, `new(150, VND)` is 150 dong.
    pub fn new(minor: i64, currency: Currency) -> Money {
        Money { minor, currency }
    }

    pub fn zero(currency: Currency) -> Money {
        Money { minor: 0, currency }
    }

    /// The whole number to store in `<name>_minor`.
    pub fn minor(self) -> i64 {
        self.minor
    }

    pub fn currency(self) -> Currency {
        self.currency
    }

    pub fn is_zero(self) -> bool {
        self.minor == 0
    }

    pub fn is_negative(self) -> bool {
        self.minor < 0
    }

    /// Refuses an amount in another currency.
    pub(crate) fn same_currency(self, other: Money) -> Result<(), MoneyError> {
        if self.currency == other.currency {
            return Ok(());
        }
        Err(MoneyError::CurrencyMismatch { expected: self.currency, found: other.currency })
    }

    fn with(self, minor: Option<i64>) -> Result<Money, MoneyError> {
        minor.map(|minor| Money { minor, ..self }).ok_or(MoneyError::Overflow)
    }

    pub fn plus(self, other: Money) -> Result<Money, MoneyError> {
        self.same_currency(other)?;
        self.with(self.minor.checked_add(other.minor))
    }

    pub fn minus(self, other: Money) -> Result<Money, MoneyError> {
        self.same_currency(other)?;
        self.with(self.minor.checked_sub(other.minor))
    }

    /// The same amount with the other sign: a sale becomes its refund.
    pub fn negated(self) -> Result<Money, MoneyError> {
        self.with(self.minor.checked_neg())
    }

    /// Which amount is larger; an error between two currencies.
    pub fn compare(self, other: Money) -> Result<Ordering, MoneyError> {
        self.same_currency(other)?;
        Ok(self.minor.cmp(&other.minor))
    }

    /// The sum, zero when there is nothing to add. The order never matters: only the total has to fit.
    pub fn sum(
        currency: Currency,
        amounts: impl IntoIterator<Item = Money>,
    ) -> Result<Money, MoneyError> {
        let zero = Money::zero(currency);
        // Cộng bằng i128 để một tổng tạm quá lớn không báo tràn khi tổng cuối vẫn vừa.
        let mut total = 0_i128;
        for amount in amounts {
            zero.same_currency(amount)?;
            total = total.checked_add(i128::from(amount.minor)).ok_or(MoneyError::Overflow)?;
        }
        zero.with(i64::try_from(total).ok())
    }

    /// Times a whole quantity: exact.
    pub fn times(self, quantity: i64) -> Result<Money, MoneyError> {
        self.with(self.minor.checked_mul(quantity))
    }

    /// Times a ratio, rounded once at the end.
    pub fn times_ratio(
        self,
        ratio: Ratio,
        rounding: impl Into<Rounding>,
    ) -> Result<Money, MoneyError> {
        let exact = i128::from(self.minor) * i128::from(ratio.numerator());
        Ok(Money {
            minor: divide(exact, i128::from(ratio.denominator()), rounding.into())?,
            ..self
        })
    }

    /// Rounded to the step of `rounding`, for cash or price points.
    pub fn rounded(self, rounding: Rounding) -> Result<Money, MoneyError> {
        self.times_ratio(Ratio::ONE, rounding)
    }
}

impl fmt::Debug for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} (minor units)", self.minor, self.currency)
    }
}
