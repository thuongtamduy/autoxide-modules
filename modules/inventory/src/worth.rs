//! Giá vốn của một nhóm hàng cùng lô: bao nhiêu cái đã biết giá, và chúng đáng bao nhiêu TẤT CẢ. Hàm thuần, số nguyên, phép chia nào cũng qua `modules-money`.
//!
//! **Phương pháp** (TT 99/2025/TT-BTC, nguyên tắc kế toán hàng tồn kho, điểm 9; ghi ở `docs/DECISIONS.md`): hàng không theo lô là bình quân gia quyền sau từng lần nhập;
//! hàng theo lô là giá đích danh của lô. Cả hai là MỘT phép tính: lô giữ tổng giá vốn của nó, hàng ra mang theo phần tương ứng, cái cuối cùng mang hết phần
//! còn lại. Không lưu đơn giá, nên không đồng nào mất vì làm tròn: tổng vào = tổng ra + còn lại, luôn đúng.
//!
//! Có hàng chưa biết giá (nhập mà không ghi giá, có từ trước khi có cột này) thì chúng ra TRƯỚC, và không ai đoán giá cho chúng.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use modules_money::{Money, MoneyError, Ratio, RoundingMode};

/// Trần giá vốn của một lô: vẫn dưới 2^53, để JSON không làm tròn.
pub(crate) const COST_MAX: i64 = 9_000_000_000_000_000;
/// Trần giá vốn của MỘT dòng người ta ghi (đơn giá × số lượng, hay chi phí mua về). Kiểm trên chính con số trong lệnh, trước khi đọc kho.
pub(crate) const LINE_COST_MAX: i64 = 100_000_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Worth {
    /// Số cái đã biết giá.
    costed: i64,
    /// Tất cả chúng đáng bao nhiêu; `None` khi `costed` là 0.
    cost: Option<Money>,
}

pub(crate) fn cost_too_large() -> Error {
    Error::conflict(
        "inventory.cost_too_large",
        "What these goods cost would become larger than this system counts.",
    )
}

/// Lỗi của phép tính tiền: chỉ tràn số là do dữ liệu người ta nhập.
pub(crate) fn wrong(error: MoneyError) -> Error {
    match error {
        MoneyError::Overflow => cost_too_large(),
        other => Error::internal(format!("cost: {}", other.code())),
    }
}

/// `quantity` cái giá `unit` mỗi cái ghi ở `field` có hợp lệ không.
pub(crate) fn check_line_cost(
    field: &str,
    unit: i64,
    quantity: i64,
    problems: &mut Vec<FieldError>,
) {
    if unit < 0 {
        problems.push(FieldError::new(field, "range", "must not be negative"));
    } else if unit.checked_mul(quantity.max(1)).is_none_or(|all| all > LINE_COST_MAX) {
        problems.push(
            FieldError::new(field, "range", "must make the line cost at most {max}")
                .with_param("max", LINE_COST_MAX),
        );
    }
}

/// Tiền của một dòng mà vượt trần thì coi như chưa biết giá: con số đó không do người đang gọi nêu ra, nên không báo lỗi cho họ.
pub(crate) fn within_line(cost: Result<Money, MoneyError>) -> Option<Money> {
    cost.ok().filter(|cost| (0..=LINE_COST_MAX).contains(&cost.minor()))
}

impl Worth {
    pub(crate) const UNKNOWN: Worth = Worth { costed: 0, cost: None };

    /// `costed` cái đáng `cost` tất cả.
    pub(crate) fn new(costed: i64, cost: Money) -> Result<Worth, Error> {
        if cost.is_negative() || cost.minor() > COST_MAX {
            return Err(cost_too_large());
        }
        Ok(if costed == 0 { Worth::UNKNOWN } else { Worth { costed, cost: Some(cost) } })
    }

    /// `quantity` cái, mỗi cái `unit`.
    pub(crate) fn each(quantity: i64, unit: Money) -> Result<Worth, Error> {
        Worth::new(quantity, unit.times(quantity).map_err(wrong)?)
    }

    /// Từ ba cột của một dòng.
    pub(crate) fn read(costed: i64, minor: i64, currency: Option<&str>) -> Result<Worth, Error> {
        if costed == 0 {
            return Ok(Worth::UNKNOWN);
        }
        let currency = currency.and_then(|code| Currency::parse(code).ok());
        let currency = currency.ok_or_else(|| Error::internal("a cost without its currency"))?;
        Ok(Worth { costed, cost: Some(Money::new(minor, currency)) })
    }

    pub(crate) fn costed(self) -> i64 {
        self.costed
    }

    pub(crate) fn cost(self) -> Option<Money> {
        self.cost
    }

    pub(crate) fn minor(self) -> i64 {
        self.cost.map_or(0, Money::minor)
    }

    pub(crate) fn currency(self) -> Option<Currency> {
        self.cost.map(Money::currency)
    }

    pub(crate) fn code(self) -> Option<String> {
        self.currency().map(|currency| currency.code().to_owned())
    }

    /// Gộp hai nhóm; `None`: không cộng được, vì hai thứ tiền khác nhau hay vì tổng vượt trần của lô.
    pub(crate) fn plus(self, other: Worth) -> Option<Worth> {
        let (Some(own), Some(more)) = (self.cost, other.cost) else {
            return Some(if self.cost.is_some() { self } else { other });
        };
        if own.currency() != more.currency() {
            return None;
        }
        let costed = self.costed.checked_add(other.costed)?;
        Worth::new(costed, own.plus(more).ok()?).ok()
    }

    /// Lấy `part` cái ra khỏi nhóm có `all` cái: (phần đi, phần ở lại). Cái chưa biết giá đi trước.
    pub(crate) fn take(self, all: i64, part: i64) -> Result<(Worth, Worth), Error> {
        let Some(cost) = self.cost else { return Ok((Worth::UNKNOWN, Worth::UNKNOWN)) };
        let gone = (part - (all - self.costed)).clamp(0, self.costed);
        if gone == 0 {
            return Ok((Worth::UNKNOWN, self));
        }
        let kept = self.costed - gone;
        // `allocate` chia theo tỉ lệ mà hai phần luôn cộng lại đúng tổng.
        let shares = cost.allocate(&[gone, kept]).map_err(wrong)?;
        let share = |at: usize| shares.get(at).copied().unwrap_or(Money::zero(cost.currency()));
        Ok((Worth::new(gone, share(0))?, Worth::new(kept, share(1))?))
    }

    /// `quantity` cái nữa giống hệt nhóm có `all` cái này: giá bình quân của nó, khi cả nhóm đã biết giá. Nhiều tới mức vượt trần của một dòng thì chưa biết giá.
    pub(crate) fn alike(self, all: i64, quantity: i64) -> Result<Worth, Error> {
        match self.cost {
            Some(cost) if self.costed == all => {
                let ratio = Ratio::new(quantity, all).map_err(wrong)?;
                let more = within_line(cost.times_ratio(ratio, RoundingMode::HalfUp));
                more.map_or(Ok(Worth::UNKNOWN), |more| Worth::new(quantity, more))
            }
            _ => Ok(Worth::UNKNOWN),
        }
    }

    /// Giá bình quân một cái, tròn nửa lên: để hiện và để so, không nhân ngược ra tổng.
    pub(crate) fn average(self) -> Result<Option<Money>, Error> {
        let Some(cost) = self.cost else { return Ok(None) };
        let one = Ratio::new(1, self.costed).map_err(wrong)?;
        cost.times_ratio(one, RoundingMode::HalfUp).map(Some).map_err(wrong)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dong(minor: i64) -> Money {
        Money::new(minor, Currency::VND)
    }

    #[test]
    fn khong_dong_nao_mat() {
        // 3 cái mua hết 100.000: 33.333 + 33.334 + 33.333.
        let mut left = Worth::new(3, dong(100_000)).unwrap();
        let (mut all, mut total) = (3, 0);
        for _ in 0..3 {
            let (gone, kept) = left.take(all, 1).unwrap();
            assert!((33_333..=33_334).contains(&gone.minor()), "{gone:?}");
            total += gone.minor();
            (left, all) = (kept, all - 1);
        }
        assert_eq!((total, left), (100_000, Worth::UNKNOWN));
    }

    /// Mọi cách lấy: hai phần cộng lại đúng nhóm, không phần nào âm, số cái biết giá không quá số cái.
    #[test]
    fn hai_phan_cong_lai_dung() {
        for all in 1..=9 {
            for costed in 0..=all {
                for minor in [0, 1, 7, 100, 99_999] {
                    let own = Worth::new(costed, dong(minor)).unwrap();
                    for part in 0..=all {
                        let (gone, kept) = own.take(all, part).unwrap();
                        assert_eq!(gone.costed() + kept.costed(), costed);
                        assert_eq!(gone.minor() + kept.minor(), own.minor());
                        assert!(gone.costed() <= part && kept.costed() <= all - part);
                        assert!(gone.minor() >= 0 && kept.minor() >= 0);
                        assert_eq!(gone.plus(kept), Some(own));
                    }
                }
            }
        }
    }

    #[test]
    fn binh_quan_va_hai_thu_tien() {
        let own = Worth::each(10, dong(10_000)).unwrap();
        let more = Worth::each(5, dong(13_000)).unwrap();
        let both = own.plus(more).unwrap();
        assert_eq!((both.costed(), both.minor()), (15, 165_000));
        assert_eq!(both.average().unwrap(), Some(dong(11_000)));
        assert_eq!(both.alike(15, 2).unwrap(), Worth::each(2, dong(11_000)).unwrap());
        // Còn cái chưa biết giá thì không suy ra giá của cái mới tìm thấy.
        assert_eq!(both.alike(16, 2).unwrap(), Worth::UNKNOWN);
        let dollars = Worth::each(1, Money::new(100, Currency::USD)).unwrap();
        assert_eq!(both.plus(dollars), None);
        assert_eq!(Worth::UNKNOWN.plus(both), Some(both));
        assert!(Worth::each(1_000_000_000, dong(i64::MAX / 2)).is_err());
        assert!(Worth::new(1, dong(COST_MAX + 1)).is_err());
        // Vượt trần: không cộng được, hay chưa biết giá; không phải lỗi, để câu trả lời không theo giá của lô.
        let full = Worth::new(3, dong(COST_MAX)).unwrap();
        assert_eq!(full.plus(more), None);
        assert_eq!(full.alike(3, 1).unwrap(), Worth::UNKNOWN);
        assert_eq!(both.alike(15, i64::MAX).unwrap(), Worth::UNKNOWN);
    }
}
