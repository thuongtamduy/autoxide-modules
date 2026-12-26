use std::fmt;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::time::Date;

/// Why a calculation was refused. [`MoneyError::code`] is stable; the text is for logs, not for clients: a module
/// answers with an error of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MoneyError {
    /// Two amounts of different currencies met in one operation.
    CurrencyMismatch { expected: Currency, found: Currency },
    /// The result does not fit in an `i64`.
    Overflow,
    /// A ratio is negative, has no denominator, or cannot be read.
    InvalidRatio,
    /// A rounding step is not a positive number.
    InvalidStep,
    /// A content or quantity that must be positive is not.
    InvalidQuantity,
    /// No parts, too many parts, a negative weight, or only zero weights.
    InvalidParts,
    /// A discount above 100%, a negative discount or a negative cap.
    InvalidDiscount,
    /// An exchange rate of zero, or between a currency and itself.
    InvalidExchangeRate,
    /// An order without lines.
    EmptyOrder,
    /// Positive and negative lines in one order: total the sale and the refund separately.
    MixedSigns,
    /// A discount names a line the order does not have.
    UnknownLine { index: usize },
    /// The rule book has no rule for this on that day.
    NoRule { name: String, day: Date },
    /// The rule book cannot be read or contradicts itself.
    InvalidRules { reason: String },
}

impl MoneyError {
    /// Stable code, prefix `money.`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::CurrencyMismatch { .. } => "money.currency_mismatch",
            Self::Overflow => "money.overflow",
            Self::InvalidRatio => "money.invalid_ratio",
            Self::InvalidStep => "money.invalid_step",
            Self::InvalidQuantity => "money.invalid_quantity",
            Self::InvalidParts => "money.invalid_parts",
            Self::InvalidDiscount => "money.invalid_discount",
            Self::InvalidExchangeRate => "money.invalid_exchange_rate",
            Self::EmptyOrder => "money.empty_order",
            Self::MixedSigns => "money.mixed_signs",
            Self::UnknownLine { .. } => "money.unknown_line",
            Self::NoRule { .. } => "money.no_rule",
            Self::InvalidRules { .. } => "money.invalid_rules",
        }
    }
}

impl fmt::Display for MoneyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())?;
        match self {
            Self::CurrencyMismatch { expected, found } => {
                write!(f, ": expected {expected}, found {found}")
            }
            Self::UnknownLine { index } => write!(f, ": line {index}"),
            Self::NoRule { name, day } => write!(f, ": `{name}` on {day}"),
            Self::InvalidRules { reason } => write!(f, ": {reason}"),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for MoneyError {}
