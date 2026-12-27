//! Khuyến mại trên phí giao: nhiều nhất MỘT chương trình, cái lợi nhất, dùng chung với mọi khoản trên tiền hàng. Phí chỉ biết sau khi tiền hàng đã chốt nên không so hai bên được; để
//! "không dùng chung" của tiền hàng chặn cả phí giao thì một khoản bớt 1.000 đ làm người mua mất 30.000 đ phí giao.

use autoxide_kernel::error::Error;
use modules_money::{Discount, Money, Ratio};

use super::{Basket, Benefit, Cut, Lowered, Reason, Rule, Step, covered, needs, normal_of};
use crate::sums::{self, add, at_most, less};

/// `goods`: các bước đã xét trên tiền hàng, như [`super::goods`] trả. `fee`: phí giao đã gồm thuế.
pub(crate) fn shipping(
    basket: &Basket,
    rules: &[Rule],
    goods: &[Step],
    fee: i64,
) -> Result<Vec<Step>, Error> {
    // Hàng đã mua thật mà còn chỗ cho quà, và quà đã tính vào nó.
    let mut paid: Vec<i64> = basket.items.iter().map(|item| item.quantity).collect();
    let mut gifts = vec![0; basket.items.len()];
    for cut in goods.iter().filter_map(|step| step.result.as_ref().ok()) {
        for (at, units) in &cut.given {
            paid[*at] -= units;
        }
        for (at, units) in &cut.reserved {
            paid[*at] -= units;
        }
        for (at, value) in &cut.charged {
            gifts[*at] = add(basket.currency, [gifts[*at], *value])?;
        }
    }
    let mut order: Vec<usize> =
        (0..rules.len()).filter(|at| rules[*at].benefit.is_on_shipping()).collect();
    order.sort_by_key(|at| rules[*at].order());
    let mut steps = Vec::with_capacity(order.len());
    for at in order {
        steps.push(Step { rule: at, result: one(basket, &rules[at], (&paid, &gifts), fee)? });
    }
    let amount = |step: &Step| step.result.as_ref().map_or(0, |cut| cut.amount);
    // Cái đứng trước thắng khi bằng nhau.
    let best = steps.iter().map(amount).max().unwrap_or(0);
    let winner = steps.iter().position(|step| step.result.is_ok() && amount(step) == best);
    for (at, step) in steps.iter_mut().enumerate() {
        if step.result.is_ok() && Some(at) != winner {
            step.result = Err(Reason::NotCombined);
        }
    }
    steps.sort_by_key(|step| step.result.is_err());
    Ok(steps)
}

fn one(
    basket: &Basket,
    rule: &Rule,
    (paid, gifts): (&[i64], &[i64]),
    fee: i64,
) -> Result<Result<Cut, Reason>, Error> {
    if let Some(reason) = needs(basket, rule)? {
        return Ok(Err(reason));
    }
    let currency = basket.currency;
    if fee == 0 {
        return Ok(Err(Reason::NoDeliveryFee));
    }
    let discount = match rule.benefit {
        Benefit::ShippingPercent(share) => {
            Ratio::per_ten_thousand(share.into()).and_then(Discount::percent)
        }
        Benefit::ShippingAmount(off) => Discount::amount(Money::new(off, currency)),
        _ => return Ok(Err(Reason::NoGoods)),
    };
    let discount = discount.map_err(sums::unexpected)?;
    let rounding = basket.policy.discount_rounding;
    let off = discount.off(Money::new(fee, currency), rounding).map_err(sums::unexpected)?;
    let (mut amount, mut lowered, mut over) = (off.minor(), Vec::new(), 0);
    if let Some(cap) = rule.cap.filter(|cap| amount > *cap) {
        amount = cap;
        lowered.push(Lowered::Program);
    }
    if let Some(cap) = rule.legal_cap {
        // Giao hàng miễn phí là dịch vụ tặng kèm: cộng với quà khác, không quá trần trên giá trị hàng phải MUA. Món đã được tặng không phải hàng mua.
        let lines = covered(basket, rule);
        let mut normal = 0;
        for at in &lines {
            normal = add(currency, [normal, normal_of(basket, *at, paid[*at].max(0))?])?;
        }
        let given = add(currency, lines.iter().map(|at| gifts[*at]))?;
        let room = less(currency, at_most(currency, normal, cap)?, given)?.max(0);
        if amount > room && rule.enforce {
            amount = room;
            lowered.push(Lowered::Law);
        } else if amount > room {
            over = less(currency, amount, room)?;
        }
    }
    if amount == 0 {
        return Ok(Err(Reason::NothingLeft));
    }
    if rule.budget_left.is_some_and(|left| amount > left) {
        return Ok(Err(Reason::UsedUp));
    }
    Ok(Ok(Cut {
        base: fee,
        amount,
        lines: Vec::new(),
        own: Vec::new(),
        bought: Vec::new(),
        reduced: Vec::new(),
        given: Vec::new(),
        charged: Vec::new(),
        reserved: Vec::new(),
        lowered,
        free: 0,
        over,
    }))
}
