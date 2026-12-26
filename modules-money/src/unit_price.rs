use crate::{Money, MoneyError, Ratio, Rounding};

/// The price of `per` units of measure when `content` of them cost `price`: 45,000 dong for 1,980 ml is 22,727 dong per
/// 1,000 ml. Both quantities are in the same base unit (g, ml…).
///
/// For display and comparison only: multiplying it back does not give `price`.
pub fn unit_price(
    price: Money,
    content: i64,
    per: i64,
    rounding: impl Into<Rounding>,
) -> Result<Money, MoneyError> {
    if content < 1 || per < 1 {
        return Err(MoneyError::InvalidQuantity);
    }
    price.times_ratio(Ratio::new(per, content)?, rounding)
}

/// What a measured quantity costs: 1,235 g at 189,000 dong per 1,000 g is 233,415 dong.
pub fn price_of_quantity(
    unit_price: Money,
    per: i64,
    quantity: i64,
    rounding: impl Into<Rounding>,
) -> Result<Money, MoneyError> {
    if per < 1 || quantity < 0 {
        return Err(MoneyError::InvalidQuantity);
    }
    unit_price.times_ratio(Ratio::new(quantity, per)?, rounding)
}
