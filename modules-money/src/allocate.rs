use crate::{Money, MoneyError};

/// Most parts one amount is split into.
pub const MAX_PARTS: usize = 1_000_000;

impl Money {
    /// Splits by weight without losing a unit: the parts always add up to `self` (largest remainder method).
    ///
    /// Each part is its exact share rounded down or up by less than one unit. The units left over go to the largest
    /// remainders, then to the larger weight, then to the earlier part. A part of weight zero gets nothing. A negative
    /// amount splits like the positive one, with the sign put back.
    pub fn allocate(self, weights: &[i64]) -> Result<Vec<Money>, MoneyError> {
        if weights.len() > MAX_PARTS || weights.iter().any(|weight| *weight < 0) {
            return Err(MoneyError::InvalidParts);
        }
        let total: u128 = weights.iter().map(|weight| u128::from(weight.unsigned_abs())).sum();
        if total == 0 {
            return Err(MoneyError::InvalidParts);
        }
        let amount = u128::from(self.minor().unsigned_abs());
        // (phần nguyên, phần dư). Tích hai số dưới 2^64 luôn vừa u128.
        let mut shares: Vec<(u128, u128)> = weights
            .iter()
            .map(|weight| {
                let exact = amount * u128::from(weight.unsigned_abs());
                (exact / total, exact % total)
            })
            .collect();
        // Số đơn vị còn lại luôn ít hơn số phần có dư, nên phần có trọng số 0 (dư 0) không bao giờ được cộng.
        let left = amount - shares.iter().map(|(whole, _)| whole).sum::<u128>();
        let mut order: Vec<usize> = (0..weights.len()).collect();
        // `sort_by` giữ thứ tự cũ khi bằng nhau: phần đứng trước được trước.
        order.sort_by(|a, b| {
            shares[*b].1.cmp(&shares[*a].1).then_with(|| weights[*b].cmp(&weights[*a]))
        });
        for index in order.into_iter().take(usize::try_from(left).unwrap_or(0)) {
            shares[index].0 += 1;
        }
        shares.into_iter().map(|(whole, _)| self.with_magnitude(whole)).collect()
    }

    /// Splits into equal parts; the first parts get the units left over. 100 in 3 is 34, 33, 33.
    pub fn split(self, parts: usize) -> Result<Vec<Money>, MoneyError> {
        if parts > MAX_PARTS {
            return Err(MoneyError::InvalidParts);
        }
        self.allocate(&vec![1; parts])
    }

    /// Độ lớn này với dấu và tiền tệ của `self`.
    fn with_magnitude(self, magnitude: u128) -> Result<Money, MoneyError> {
        let magnitude = i128::try_from(magnitude).map_err(|_| MoneyError::Overflow)?;
        let signed = if self.is_negative() { -magnitude } else { magnitude };
        let minor = i64::try_from(signed).map_err(|_| MoneyError::Overflow)?;
        Ok(Money::new(minor, self.currency()))
    }
}
