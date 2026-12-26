//! Cộng, trừ, phần trăm của số tiền cùng tiền tệ: vỏ mỏng của `modules_money`, để không phép tính tiền nào ở module này tự viết.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use modules_money::{Money, MoneyError, Ratio, RoundingMode};

/// Số tiền lớn nhất người ta khai được: JSON giữ đúng số nguyên tới 2^53.
pub(crate) const AMOUNT_MAX: i64 = 999_999_999_999_999;
/// 100%, theo phần vạn.
pub(crate) const WHOLE: i32 = 10_000;

/// Lỗi của phép tính tiền: số quá lớn là do thứ người ta gửi, còn lại là lỗi của máy chủ.
pub(crate) fn unexpected(error: MoneyError) -> Error {
    match error {
        MoneyError::Overflow => {
            Error::conflict("promotions.amount_too_large", "The amounts are too large.")
        }
        other => Error::internal(other),
    }
}

pub(crate) fn add(
    currency: Currency,
    amounts: impl IntoIterator<Item = i64>,
) -> Result<i64, Error> {
    let amounts = amounts.into_iter().map(|minor| Money::new(minor, currency));
    Ok(Money::sum(currency, amounts).map_err(unexpected)?.minor())
}

pub(crate) fn less(currency: Currency, from: i64, taken: i64) -> Result<i64, Error> {
    let left = Money::new(from, currency).minus(Money::new(taken, currency));
    Ok(left.map_err(unexpected)?.minor())
}

pub(crate) fn times(currency: Currency, price: i64, quantity: i64) -> Result<i64, Error> {
    Ok(Money::new(price, currency).times(quantity).map_err(unexpected)?.minor())
}

/// `numerator / denominator` của `amount`.
pub(crate) fn part(
    currency: Currency,
    amount: i64,
    (numerator, denominator): (i64, i64),
    mode: RoundingMode,
) -> Result<i64, Error> {
    let ratio = Ratio::new(numerator, denominator).map_err(unexpected)?;
    let part = Money::new(amount, currency).times_ratio(ratio, mode).map_err(unexpected)?;
    Ok(part.minor())
}

/// Phần vạn của `amount`. Trần của luật làm tròn XUỐNG: không bao giờ vượt quá dù một đồng.
pub(crate) fn at_most(currency: Currency, amount: i64, share: i32) -> Result<i64, Error> {
    part(currency, amount, (share.into(), WHOLE.into()), RoundingMode::Down)
}

/// Chia `amount` theo `weights`, tổng đúng bằng `amount` (phần dư lớn nhất). Mọi trọng số bằng 0: không ai được gì.
pub(crate) fn split(currency: Currency, amount: i64, weights: &[i64]) -> Result<Vec<i64>, Error> {
    if weights.iter().all(|weight| *weight == 0) {
        return Ok(vec![0; weights.len()]);
    }
    let shares = Money::new(amount, currency).allocate(weights).map_err(unexpected)?;
    Ok(shares.into_iter().map(Money::minor).collect())
}
