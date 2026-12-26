use autoxide_kernel::currency::Currency;
use serde::Deserialize;

use crate::{
    Discount, DiscountTiming, Money, MoneyError, Rounding, RoundingMode, TaxTreatment, Taxed,
};

/// What the prices of the lines are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceBasis {
    /// Tax is inside the price: the buyer pays the sum of the prices.
    TaxIncluded,
    /// Tax is added on top.
    TaxExcluded,
}

/// Where tax is rounded. The two differ by some units on the same order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaxMethod {
    /// Once per rate, on the total of its lines, then shared out to the lines: the tax of every rate total is its net
    /// amount times the rate, to within one unit.
    PerRate,
    /// On every line, then added up: the same holds on every line, while totals can be off by one unit per line.
    PerLine,
}

impl TaxMethod {
    /// `per_rate` or `per_line`: the value of a setting.
    pub fn as_str(self) -> &'static str {
        match self {
            TaxMethod::PerRate => "per_rate",
            TaxMethod::PerLine => "per_line",
        }
    }

    /// Reads what [`as_str`](Self::as_str) wrote; `None`: something else.
    pub fn parse(raw: &str) -> Option<TaxMethod> {
        [TaxMethod::PerRate, TaxMethod::PerLine].into_iter().find(|one| one.as_str() == raw)
    }
}

/// Every choice that changes the numbers. The Vietnamese defaults: [`crate::RuleBook::policy_on`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub prices: PriceBasis,
    pub tax_method: TaxMethod,
    pub tax_rounding: RoundingMode,
    pub discount_timing: DiscountTiming,
    /// For percentage discounts.
    pub discount_rounding: Rounding,
    /// For [`Policy::cash_due`] only: totals and invoices never use it.
    pub cash_rounding: Rounding,
}

/// One line: price times quantity, and how it is taxed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub amount: Money,
    pub tax: TaxTreatment,
}

/// What came out for one line, in the order the lines were given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct LineTotals {
    /// The amount given, in the basis of the prices.
    pub amount: Money,
    /// Its share of the discounts before tax, in the basis of the prices.
    pub discount: Money,
    pub tax: TaxTreatment,
    /// After the discounts before tax: what the invoice shows.
    pub taxed: Taxed,
    /// Its share of the discounts after tax.
    pub discount_after_tax: Money,
    /// `taxed.gross() − discount_after_tax`.
    pub payable: Money,
}

/// The lines of one tax treatment together, as an invoice lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RateTotals {
    pub tax: TaxTreatment,
    pub taxed: Taxed,
}

/// A whole order. Lines, rates and totals always add up to the last unit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OrderTotals {
    pub lines: Vec<LineTotals>,
    /// One entry per tax treatment, in the order of [`TaxTreatment`].
    pub rates: Vec<RateTotals>,
    /// What each discount took off, in the order the discounts were given.
    pub discounts: Vec<Money>,
    pub taxed: Taxed,
    pub discount_after_tax: Money,
    pub payable: Money,
}

/// The amount to collect in cash and what the rounding changed (`due − payable`; negative when the buyer pays less).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CashDue {
    pub due: Money,
    pub adjustment: Money,
}

impl Policy {
    /// The same policy with another tax method: a shop follows the one its e-invoice provider checks with.
    #[must_use]
    pub fn with_tax_method(self, tax_method: TaxMethod) -> Policy {
        Policy { tax_method, ..self }
    }

    /// Totals an order: discounts before tax, then tax, then discounts after tax.
    ///
    /// Discounts apply in the order given, each to what the one before left, and are shared out to their lines by amount
    /// ([`Money::allocate`]; between equal lines the lower tax rate comes first). The order of the lines changes no total,
    /// as long as every discount covers all of them.
    ///
    /// All lines have the same sign. A refund of whole lines is the same call with negative amounts and gives the
    /// same numbers with a minus sign; for part of a line, split its stored totals ([`Taxed::split`]) instead.
    ///
    /// At most [`crate::MAX_PARTS`] lines; a module that takes lines from a client sets a far lower limit.
    pub fn total(&self, lines: &[Line], discounts: &[Discount]) -> Result<OrderTotals, MoneyError> {
        let first = lines.first().ok_or(MoneyError::EmptyOrder)?;
        if lines.iter().any(|line| line.amount.is_negative()) {
            if lines.iter().any(|line| line.amount.minor() > 0) {
                return Err(MoneyError::MixedSigns);
            }
            let sale = lines
                .iter()
                .map(|line| Ok(Line { amount: line.amount.negated()?, ..*line }))
                .collect::<Result<Vec<Line>, MoneyError>>()?;
            return self.total(&sale, discounts)?.negated();
        }
        let currency = first.amount.currency();
        let amounts: Vec<Money> = lines.iter().map(|line| line.amount).collect();
        // Báo sai tiền tệ và tràn tổng ngay từ đầu.
        Money::sum(currency, amounts.iter().copied())?;

        let mut taken = vec![Money::zero(currency); discounts.len()];
        let discounted =
            self.apply(DiscountTiming::BeforeTax, lines, &amounts, discounts, &mut taken)?;
        let (taxed, rates) = self.tax(currency, lines, &discounted)?;
        let gross: Vec<Money> = taxed.iter().map(|one| one.gross()).collect();
        let payable = self.apply(DiscountTiming::AfterTax, lines, &gross, discounts, &mut taken)?;

        let lines = lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                Ok(LineTotals {
                    amount: line.amount,
                    discount: line.amount.minus(discounted[index])?,
                    tax: line.tax,
                    taxed: taxed[index],
                    discount_after_tax: gross[index].minus(payable[index])?,
                    payable: payable[index],
                })
            })
            .collect::<Result<Vec<LineTotals>, MoneyError>>()?;
        Ok(OrderTotals {
            rates,
            discounts: taken,
            taxed: Taxed::from_parts(
                Money::sum(currency, lines.iter().map(|line| line.taxed.net()))?,
                Money::sum(currency, lines.iter().map(|line| line.taxed.tax()))?,
            )?,
            discount_after_tax: Money::sum(
                currency,
                lines.iter().map(|line| line.discount_after_tax),
            )?,
            payable: Money::sum(currency, payable)?,
            lines,
        })
    }

    /// The amount to collect when the buyer pays in cash. The invoice keeps `payable`.
    pub fn cash_due(&self, payable: Money) -> Result<CashDue, MoneyError> {
        let due = payable.rounded(self.cash_rounding)?;
        Ok(CashDue { due, adjustment: due.minus(payable)? })
    }

    /// Trừ lần lượt các giảm giá của một thời điểm; trả số còn lại của từng dòng, ghi số đã trừ vào `taken`.
    fn apply(
        &self,
        timing: DiscountTiming,
        lines: &[Line],
        amounts: &[Money],
        discounts: &[Discount],
        taken: &mut [Money],
    ) -> Result<Vec<Money>, MoneyError> {
        let mut left = amounts.to_vec();
        for (discount, taken) in discounts.iter().zip(taken) {
            if discount.timing_or(self.discount_timing) != timing {
                continue;
            }
            let mut chosen: Vec<usize> = match discount.lines() {
                Some(lines) => lines.to_vec(),
                None => (0..left.len()).collect(),
            };
            if let Some(index) = chosen.iter().find(|index| **index >= left.len()) {
                return Err(MoneyError::UnknownLine { index: *index });
            }
            // Hai dòng bằng tiền mà khác thuế: đồng lẻ phải rơi vào cùng một mức thuế dù dòng nào đứng trước.
            chosen.sort_by_key(|index| lines[*index].tax);
            let base = Money::sum(taken.currency(), chosen.iter().map(|index| left[*index]))?;
            let off = discount.off(base, self.discount_rounding)?;
            *taken = off;
            if off.is_zero() {
                continue;
            }
            // `off` không quá `base` nên phần của mỗi dòng không quá số còn lại của dòng đó.
            let weights: Vec<i64> = chosen.iter().map(|index| left[*index].minor()).collect();
            for (index, share) in chosen.into_iter().zip(off.allocate(&weights)?) {
                left[index] = left[index].minus(share)?;
            }
        }
        Ok(left)
    }

    /// Thuế của từng dòng và của từng mức thuế.
    fn tax(
        &self,
        currency: Currency,
        lines: &[Line],
        amounts: &[Money],
    ) -> Result<(Vec<Taxed>, Vec<RateTotals>), MoneyError> {
        // Xếp dòng theo mức thuế rồi cắt thành từng nhóm; trong nhóm, dòng giữ thứ tự cũ.
        let mut order: Vec<usize> = (0..lines.len()).collect();
        order.sort_by_key(|index| lines[*index].tax);

        let zero = Taxed::from_parts(Money::zero(currency), Money::zero(currency))?;
        let mut taxed = vec![zero; lines.len()];
        let mut rates = Vec::new();
        for members in order.chunk_by(|one, next| lines[*one].tax == lines[*next].tax) {
            let treatment = lines[members[0]].tax;
            if self.tax_method == TaxMethod::PerLine {
                for index in members {
                    taxed[*index] = self.taxed(amounts[*index], treatment)?;
                }
            } else {
                let base = Money::sum(currency, members.iter().map(|index| amounts[*index]))?;
                if !base.is_zero() {
                    let weights: Vec<i64> =
                        members.iter().map(|index| amounts[*index].minor()).collect();
                    let shares = self.taxed(base, treatment)?.tax().allocate(&weights)?;
                    for (index, tax) in members.iter().zip(shares) {
                        let net = match self.prices {
                            PriceBasis::TaxExcluded => amounts[*index],
                            PriceBasis::TaxIncluded => amounts[*index].minus(tax)?,
                        };
                        taxed[*index] = Taxed::from_parts(net, tax)?;
                    }
                }
            }
            let sum = |part: fn(Taxed) -> Money| {
                Money::sum(currency, members.iter().map(|index| part(taxed[*index])))
            };
            rates.push(RateTotals {
                tax: treatment,
                taxed: Taxed::from_parts(sum(Taxed::net)?, sum(Taxed::tax)?)?,
            });
        }
        Ok((taxed, rates))
    }

    fn taxed(&self, amount: Money, treatment: TaxTreatment) -> Result<Taxed, MoneyError> {
        match self.prices {
            PriceBasis::TaxIncluded => {
                Taxed::from_gross(amount, treatment.rate(), self.tax_rounding)
            }
            PriceBasis::TaxExcluded => Taxed::from_net(amount, treatment.rate(), self.tax_rounding),
        }
    }
}

impl OrderTotals {
    fn negated(self) -> Result<OrderTotals, MoneyError> {
        Ok(OrderTotals {
            lines: self
                .lines
                .into_iter()
                .map(|line| {
                    Ok(LineTotals {
                        amount: line.amount.negated()?,
                        discount: line.discount.negated()?,
                        tax: line.tax,
                        taxed: line.taxed.negated()?,
                        discount_after_tax: line.discount_after_tax.negated()?,
                        payable: line.payable.negated()?,
                    })
                })
                .collect::<Result<_, MoneyError>>()?,
            rates: self
                .rates
                .into_iter()
                .map(|rate| Ok(RateTotals { taxed: rate.taxed.negated()?, ..rate }))
                .collect::<Result<_, MoneyError>>()?,
            discounts: self
                .discounts
                .into_iter()
                .map(Money::negated)
                .collect::<Result<_, MoneyError>>()?,
            taxed: self.taxed.negated()?,
            discount_after_tax: self.discount_after_tax.negated()?,
            payable: self.payable.negated()?,
        })
    }
}
