use serde::Deserialize;

use crate::MoneyError;

/// What happens to the part that does not fit. Every mode mirrors around zero (`-2.5` rounds like `2.5` with the sign
/// put back), so a refund is exactly the sale with a minus sign.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoundingMode {
    /// To the nearest; a tie goes away from zero (2.5 → 3, −2.5 → −3).
    HalfUp,
    /// To the nearest; a tie goes to the even neighbour (2.5 → 2, 3.5 → 4).
    HalfEven,
    /// Towards zero (2.9 → 2, −2.9 → −2).
    Down,
    /// Away from zero (2.1 → 3, −2.1 → −3).
    Up,
}

/// A mode, and the step the result is a multiple of, in smallest units: step 500 rounds dong to 500-dong notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rounding {
    mode: RoundingMode,
    step: i64,
}

impl Rounding {
    /// Rounds to a multiple of `step`, which must be positive.
    pub fn to_step(mode: RoundingMode, step: i64) -> Result<Rounding, MoneyError> {
        if step < 1 {
            return Err(MoneyError::InvalidStep);
        }
        Ok(Rounding { mode, step })
    }

    pub fn mode(self) -> RoundingMode {
        self.mode
    }

    pub fn step(self) -> i64 {
        self.step
    }
}

/// Rounds to one smallest unit.
impl From<RoundingMode> for Rounding {
    fn from(mode: RoundingMode) -> Rounding {
        Rounding { mode, step: 1 }
    }
}

/// `numerator / denominator`, rounded. Mọi phép làm tròn của thư viện đi qua hàm này.
pub(crate) fn divide(
    numerator: i128,
    denominator: i128,
    rounding: Rounding,
) -> Result<i64, MoneyError> {
    if denominator < 1 {
        return Err(MoneyError::InvalidRatio);
    }
    let step = i128::from(rounding.step);
    let unit = denominator.checked_mul(step).ok_or(MoneyError::Overflow)?;
    // Phép chia nguyên của Rust cắt về phía 0, phần dư mang dấu của số bị chia.
    let whole = numerator / unit;
    let rest = (numerator % unit).unsigned_abs();
    // So `rest` với phần còn thiếu, không so `2 * rest` với `unit`: nhân đôi có thể tràn.
    let missing = unit.unsigned_abs() - rest;
    let away = rest != 0
        && match rounding.mode {
            RoundingMode::Down => false,
            RoundingMode::Up => true,
            RoundingMode::HalfUp => rest >= missing,
            RoundingMode::HalfEven => rest > missing || (rest == missing && whole % 2 != 0),
        };
    // Còn dư thì `unit` ≥ 2, nên `whole` cách xa biên và cộng thêm 1 không tràn.
    let steps = if away { whole + numerator.signum() } else { whole };
    let result = steps.checked_mul(step).ok_or(MoneyError::Overflow)?;
    i64::try_from(result).map_err(|_| MoneyError::Overflow)
}
