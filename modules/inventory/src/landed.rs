//! Giá vốn của hàng về theo đơn mua: đơn giá của đơn hay của hoá đơn, đổi sang tiền của cửa hàng, cộng phần chi phí mua về.
//!
//! Giá đã thoả thuận nằm ở đơn mà người nhận hàng có thể không được xem. Nên câu trả lời cho họ chỉ theo con số họ gửi và việc đơn CÓ đơn giá hay không, không
//! bao giờ theo đơn giá đó là bao nhiêu.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use modules_money::{ExchangeRate, Money, RoundingMode};

use crate::entity::{Purchase, PurchaseLine};
use crate::purchases::{Arrival, ArrivedLine, currency_of};
use crate::worth::{LINE_COST_MAX, within_line, wrong};

/// Tiền hàng ghi trên hoá đơn, theo tiền của đơn mua.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArrivedCost {
    Each(i64),
    /// Cả dòng: 3 cái 100.000 đồng thì đơn giá không tròn, tổng thì đúng.
    Total(i64),
}

/// Giá vốn của một dòng hàng về.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Landed {
    /// Đơn mua hay người nhận có nêu giá, dù tính ra được hay không.
    pub priced: bool,
    /// Bằng tiền của cửa hàng, đã gồm phần chi phí mua về; `None`: chưa biết.
    pub cost: Option<Money>,
}

/// Giá vốn của từng dòng. Tiền của một dòng vượt trần thì là lỗi khi người nhận tự nêu giá đó hay được xem nó (`sees`); không thì dòng đó chưa biết giá.
pub(crate) fn landed(
    row: &Purchase,
    known: &[PurchaseLine],
    input: &Arrival,
    own: Currency,
    sees: bool,
) -> Result<Vec<Landed>, Error> {
    let one = |problem: FieldError| Error::validation(vec![problem]);
    let currency = currency_of(&row.currency)?;
    let agreed = |line: &ArrivedLine| {
        let known = known.iter().find(|known| known.id == line.line_id);
        known.and_then(|known| known.unit_cost_minor).map(ArrivedCost::Each)
    };
    let given: Vec<Option<ArrivedCost>> =
        input.lines.iter().map(|line| line.cost.or_else(|| agreed(line))).collect();
    let rate =
        match input.exchange_rate {
            Some(_) if currency == own => {
                return Err(one(FieldError::new(
                    "exchange_rate",
                    "not_allowed",
                    "must be left out: the purchase is in the currency of the shop",
                )));
            }
            None if currency != own && given.iter().any(Option::is_some) => {
                return Err(one(FieldError::new(
                    "exchange_rate",
                    "required",
                    "must say what one unit of the purchase currency is worth",
                )));
            }
            Some(rate) => Some(ExchangeRate::new(currency, own, rate).map_err(|_| {
                one(FieldError::new("exchange_rate", "range", "must be more than 0"))
            })?),
            None => None,
        };
    let extra = Money::new(input.extra_cost_minor.unwrap_or(0), own);
    if !extra.is_zero() && given.iter().any(Option::is_none) {
        return Err(one(FieldError::new(
            "extra_cost_minor",
            "needs_costs",
            "can only be shared out when every line has a cost",
        )));
    }
    let mut costs = Vec::new();
    for (at, (line, given)) in input.lines.iter().zip(&given).enumerate() {
        let cost = given.and_then(|cost| {
            let cost = match cost {
                ArrivedCost::Each(minor) => Money::new(minor, currency).times(line.quantity),
                ArrivedCost::Total(minor) => Ok(Money::new(minor, currency)),
            };
            within_line(cost.and_then(|cost| match rate {
                Some(rate) => rate.convert(cost, RoundingMode::HalfUp),
                None => Ok(cost),
            }))
        });
        if cost.is_none() && given.is_some() && (sees || line.cost.is_some()) {
            // Giá người nhận tự nêu đã kiểm trước khi đổi tiền, nên có tỷ giá thì tỷ giá là con số sai.
            let field = if rate.is_some() {
                "exchange_rate".into()
            } else {
                format!("lines.{at}.quantity")
            };
            let problem =
                FieldError::new(field, "range", "must make every line cost at most {max}");
            return Err(one(problem.with_param("max", LINE_COST_MAX)));
        }
        costs.push(cost);
    }
    let priced = given.iter().map(Option::is_some);
    let all = |costs: Vec<Option<Money>>| {
        priced.zip(costs).map(|(priced, cost)| Landed { priced, cost }).collect()
    };
    if extra.is_zero() {
        return Ok(all(costs));
    }
    // Một dòng vượt trần thì không biết chia chi phí ra sao: cả lần nhận chờ người khai giá.
    let Some(full) = costs.iter().copied().collect::<Option<Vec<Money>>>() else {
        return Ok(all(vec![None; costs.len()]));
    };
    // Chia theo giá trị; hàng cho không hết thì theo số lượng.
    let mut weights: Vec<i64> = full.iter().map(|cost| cost.minor()).collect();
    if weights.iter().all(|weight| *weight == 0) {
        weights = input.lines.iter().map(|line| line.quantity).collect();
    }
    let shares = extra.allocate(&weights).map_err(wrong)?;
    let full = full.into_iter().zip(shares);
    let full: Result<Vec<_>, Error> =
        full.map(|(cost, share)| cost.plus(share).map(Some).map_err(wrong)).collect();
    Ok(all(full?))
}
