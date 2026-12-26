use serde::Deserialize;

use crate::{Money, MoneyError, Ratio, Rounding};

/// Whether a discount lowers the amount that is taxed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscountTiming {
    /// The seller lowers the price: tax is computed on what is left. In the same basis as the prices (a fixed amount off
    /// prices that include tax includes tax too).
    BeforeTax,
    /// Tax stays as if there were no discount; only the amount to pay goes down, as with a voucher somebody else pays for.
    AfterTax,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    Percent(Ratio),
    Amount(Money),
}

/// A percentage or a fixed amount off, with an optional cap. Never takes off more than there is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discount {
    value: Value,
    cap: Option<Money>,
    timing: Option<DiscountTiming>,
    lines: Option<Vec<usize>>,
}

impl Discount {
    /// A share of the price, 100% at most.
    pub fn percent(share: Ratio) -> Result<Discount, MoneyError> {
        if share > Ratio::ONE {
            return Err(MoneyError::InvalidDiscount);
        }
        Ok(Discount { value: Value::Percent(share), cap: None, timing: None, lines: None })
    }

    /// A fixed amount.
    pub fn amount(off: Money) -> Result<Discount, MoneyError> {
        if off.is_negative() {
            return Err(MoneyError::InvalidDiscount);
        }
        Ok(Discount { value: Value::Amount(off), cap: None, timing: None, lines: None })
    }

    /// Takes off `cap` at most.
    pub fn with_cap(mut self, cap: Money) -> Result<Discount, MoneyError> {
        if cap.is_negative() {
            return Err(MoneyError::InvalidDiscount);
        }
        self.cap = Some(cap);
        Ok(self)
    }

    /// Overrides the timing of the policy for this discount.
    pub fn with_timing(mut self, timing: DiscountTiming) -> Discount {
        self.timing = Some(timing);
        self
    }

    /// Applies to these lines of the order only (positions from 0). Without it, to every line.
    pub fn on_lines(mut self, lines: impl IntoIterator<Item = usize>) -> Discount {
        let mut lines: Vec<usize> = lines.into_iter().collect();
        lines.sort_unstable();
        lines.dedup();
        self.lines = Some(lines);
        self
    }

    pub(crate) fn timing_or(&self, default: DiscountTiming) -> DiscountTiming {
        self.timing.unwrap_or(default)
    }

    pub(crate) fn lines(&self) -> Option<&[usize]> {
        self.lines.as_deref()
    }

    /// What this takes off `base`: rounded, then capped, then limited to `base`. For a negative `base` (a refund) the
    /// answer is the same with the sign put back.
    pub fn off(&self, base: Money, rounding: impl Into<Rounding>) -> Result<Money, MoneyError> {
        if base.is_negative() {
            return self.off(base.negated()?, rounding)?.negated();
        }
        let mut off = match self.value {
            Value::Percent(share) => base.times_ratio(share, rounding)?,
            Value::Amount(off) => off,
        };
        for limit in self.cap.into_iter().chain([base]) {
            if off.compare(limit)?.is_gt() {
                off = limit;
            }
        }
        Ok(off)
    }
}
