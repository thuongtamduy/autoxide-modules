//! Một chương trình trên số còn lại của từng dòng: trừ bao nhiêu, ở dòng nào.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use autoxide_kernel::error::Error;
use modules_money::{Discount, Line, Money, Ratio, RoundingMode};

use super::{
    Basket, Benefit, CountBy, Cut, Lowered, Reason, Rule, State, Tier, TierPrice, covered, needs,
};
use crate::sums::{self, WHOLE, add, at_most, less, part, split, times};

/// Phần của từng dòng, cùng thứ tự và số dòng với giỏ.
type Shares = Vec<i64>;

/// Khoản giảm trước khi qua các trần.
struct Raw {
    base: i64,
    shares: Shares,
    free: i64,
    lowered: bool,
    over: i64,
}

pub(super) fn one(
    basket: &Basket,
    rule: &Rule,
    state: &State,
) -> Result<Result<Cut, Reason>, Error> {
    if let Some(reason) = needs(basket, rule)? {
        return Ok(Err(reason));
    }
    let currency = basket.currency;
    let covered = covered(basket, rule);
    let raw = match &rule.benefit {
        Benefit::Percent(share) => Ok(simple(
            basket,
            state,
            &covered,
            Discount::percent(ratio(*share)?).map_err(sums::unexpected)?,
        )?),
        Benefit::Amount(off) => {
            let off = Discount::amount(Money::new(*off, currency)).map_err(sums::unexpected)?;
            Ok(simple(basket, state, &covered, off)?)
        }
        Benefit::AmountEach(off) => {
            let mut shares = vec![0; state.left.len()];
            for at in &covered {
                let off = times(currency, *off, basket.items[*at].quantity)?;
                shares[*at] = off.min(state.left[*at]);
            }
            Ok(Raw {
                base: left_of(basket, state, &covered)?,
                shares,
                free: 0,
                lowered: false,
                over: 0,
            })
        }
        Benefit::BuyGet { buy, get, percent, max_sets } => {
            buy_get(basket, rule, state, covered, (*buy, *get), *percent, *max_sets)?
        }
        Benefit::Tiers { by, steps } => tiers(basket, state, &covered, *by, steps)?,
        // Phí giao tính ở `shipping.rs`.
        Benefit::ShippingPercent(_) | Benefit::ShippingAmount(_) => Err(Reason::NoGoods),
    };
    match raw {
        Ok(raw) => limit(basket, rule, state, raw),
        Err(reason) => Ok(Err(reason)),
    }
}

fn ratio(share: i32) -> Result<Ratio, Error> {
    Ratio::per_ten_thousand(share.into()).map_err(sums::unexpected)
}

fn left_of(basket: &Basket, state: &State, lines: &[usize]) -> Result<i64, Error> {
    add(basket.currency, lines.iter().map(|at| state.left[*at]))
}

/// Phần trăm hay số tiền trên TỔNG các dòng `lines`, chia xuống chúng: đúng phép của `modules_money::Policy::total`, nên đơn hàng tính lại cũng ra số này.
fn simple(
    basket: &Basket,
    state: &State,
    lines: &[usize],
    discount: Discount,
) -> Result<Raw, Error> {
    let given: Vec<Line> = lines
        .iter()
        .map(|at| Line {
            amount: Money::new(state.left[*at], basket.currency),
            tax: basket.items[*at].tax,
        })
        .collect();
    let answer = basket.policy.total(&given, &[discount]).map_err(sums::unexpected)?;
    let mut shares = vec![0; state.left.len()];
    for (at, line) in lines.iter().zip(&answer.lines) {
        shares[*at] = line.discount.minor();
    }
    Ok(Raw { base: left_of(basket, state, lines)?, shares, free: 0, lowered: false, over: 0 })
}

/// So đơn giá hai dòng mà không chia: `left / quantity`.
fn cheaper(basket: &Basket, state: &State, a: usize, b: usize) -> Ordering {
    let price = |at: usize, other: usize| {
        i128::from(state.left[at]) * i128::from(basket.items[other].quantity)
    };
    price(a, b).cmp(&price(b, a)).then(a.cmp(&b))
}

/// Mua X tặng Y. Món được giảm là món RẺ nhất. Số giảm chia trên cả bộ (hàng mua và hàng tặng) theo tiền, như một combo: trả lại món nào thì hoàn đúng phần của món đó, không ai trả hàng mua,
/// lấy lại đủ tiền mà giữ quà.
fn buy_get(
    basket: &Basket,
    rule: &Rule,
    state: &State,
    covered: Vec<usize>,
    (buy, get): (i64, i64),
    percent: i32,
    max_sets: Option<i64>,
) -> Result<Result<Raw, Reason>, Error> {
    let currency = basket.currency;
    let count = |lines: &[usize]| lines.iter().map(|at| basket.items[*at].quantity).sum::<i64>();
    let own = rule.gifts.is_empty();
    let gifts: Vec<usize> = if own {
        covered.clone()
    } else {
        (0..basket.items.len()).filter(|at| rule.gives(&basket.items[*at])).collect()
    };
    let size = if own { buy.saturating_add(get) } else { buy };
    let sets = (count(&covered) / size.max(1)).min(max_sets.unwrap_or(i64::MAX));
    if sets == 0 {
        return Ok(Err(Reason::BuyMore));
    }
    let free = sets.saturating_mul(get).min(count(&gifts));
    if free == 0 {
        return Ok(Err(Reason::GiftMissing));
    }
    let mut cheapest = gifts.clone();
    cheapest.sort_by(|a, b| cheaper(basket, state, *a, *b));
    let (mut value, mut normal_free, mut wanted) = (0, 0, free);
    for at in cheapest {
        let item = &basket.items[at];
        let units = wanted.min(item.quantity);
        if units == 0 {
            break;
        }
        let of = |amount: i64| part(currency, amount, (units, item.quantity), RoundingMode::HalfUp);
        value = add(currency, [value, of(state.left[at])?])?;
        normal_free = add(currency, [normal_free, of(item.normal)?])?;
        wanted -= units;
    }
    value = part(currency, value, (percent.into(), WHOLE.into()), RoundingMode::HalfUp)?;
    let mut lines = covered.clone();
    lines.extend(gifts.iter().filter(|at| !covered.contains(at)));
    lines.sort_unstable();
    // Quà không được quá trần của luật trên giá trị hàng phải MUA, không phải trên cả bộ.
    let (mut lowered, mut over) = (false, 0);
    if let Some(cap) = rule.legal_cap {
        let normal = add(currency, covered.iter().map(|at| basket.items[*at].normal))?;
        let paid = if own { less(currency, normal, normal_free)? } else { normal };
        let given = add(currency, covered.iter().map(|at| state.gifts[*at]))?;
        let most = less(currency, at_most(currency, paid, cap)?, given)?.max(0);
        if value > most && rule.enforce {
            (value, lowered) = (most, true);
        } else if value > most {
            over = less(currency, value, most)?;
        }
    }
    let base = left_of(basket, state, &lines)?;
    let weights: Vec<i64> = lines.iter().map(|at| state.left[*at]).collect();
    let mut shares = vec![0; state.left.len()];
    for (at, share) in lines.iter().zip(split(currency, value.min(base), &weights)?) {
        shares[*at] = share;
    }
    Ok(Ok(Raw { base, shares, free, lowered, over }))
}

fn tiers(
    basket: &Basket,
    state: &State,
    covered: &[usize],
    by: CountBy,
    steps: &[Tier],
) -> Result<Result<Raw, Reason>, Error> {
    let currency = basket.currency;
    let mut groups: BTreeMap<uuid::Uuid, Vec<usize>> = BTreeMap::new();
    for at in covered {
        let item = &basket.items[*at];
        let key = match by {
            CountBy::Variant => item.variant_id,
            CountBy::Product => item.product_id,
            CountBy::All => uuid::Uuid::nil(),
        };
        groups.entry(key).or_default().push(*at);
    }
    let mut shares = vec![0; state.left.len()];
    let mut reached = Vec::new();
    for lines in groups.into_values() {
        let count: i64 = lines.iter().map(|at| basket.items[*at].quantity).sum();
        let Some(step) = steps.iter().filter(|step| step.from <= count).max_by_key(|one| one.from)
        else {
            continue;
        };
        match step.price {
            TierPrice::Percent(share) => {
                let off = Discount::percent(ratio(share)?).map_err(sums::unexpected)?;
                let own = simple(basket, state, &lines, off)?;
                for at in &lines {
                    shares[*at] = own.shares[*at];
                }
            }
            TierPrice::Each(price) => {
                for at in &lines {
                    let whole = times(currency, price, basket.items[*at].quantity)?;
                    shares[*at] = less(currency, state.left[*at], whole)?.max(0);
                }
            }
        }
        reached.extend(lines);
    }
    if reached.is_empty() {
        return Ok(Err(Reason::BuyMore));
    }
    let base = left_of(basket, state, &reached)?;
    Ok(Ok(Raw { base, shares, free: 0, lowered: false, over: 0 }))
}

/// Hạ `shares` xuống tổng `most`, mỗi phần theo tỉ lệ của nó nên không phần nào tăng.
fn shrink(basket: &Basket, shares: &mut Shares, most: i64) -> Result<bool, Error> {
    let total = add(basket.currency, shares.iter().copied())?;
    if total <= most {
        return Ok(false);
    }
    *shares = split(basket.currency, most.max(0), shares)?;
    Ok(true)
}

/// Các trần: của chương trình, của đơn, rồi của luật trên từng dòng.
fn limit(
    basket: &Basket,
    rule: &Rule,
    state: &State,
    raw: Raw,
) -> Result<Result<Cut, Reason>, Error> {
    let currency = basket.currency;
    let Raw { base, mut shares, free, lowered: by_law, mut over } = raw;
    if add(currency, shares.iter().copied())? == 0 {
        return Ok(Err(Reason::NothingLeft));
    }
    let mut lowered = Vec::new();
    if let Some(cap) = rule.cap
        && shrink(basket, &mut shares, cap)?
    {
        lowered.push(Lowered::Program);
    }
    if let Some(room) = state.order_room
        && shrink(basket, &mut shares, room)?
    {
        lowered.push(Lowered::Order);
    }
    let mut law = by_law;
    // Trần của quà tính trên hàng phải mua, đã xét ở `buy_get`: chia quà xuống giá cả bộ không biến nó thành giảm giá.
    let on_lines = rule.legal_cap.filter(|_| !matches!(rule.benefit, Benefit::BuyGet { .. }));
    if let Some(cap) = on_lines {
        let mut past = 0;
        for (at, share) in shares.iter_mut().enumerate().filter(|(_, share)| **share > 0) {
            let item = &basket.items[at];
            // Phần đã giảm trước đó, kể cả đợt giảm giá của `catalog`, cùng tính vào trần.
            let already = less(currency, item.normal, state.left[at])?;
            let room = less(currency, at_most(currency, item.normal, cap)?, already)?.max(0);
            if *share > room && rule.enforce {
                (*share, law) = (room, true);
            } else if *share > room {
                past = add(currency, [past, less(currency, *share, room)?])?;
            }
        }
        over = over.max(past);
    }
    if law {
        lowered.push(Lowered::Law);
    }
    let amount = add(currency, shares.iter().copied())?;
    if amount == 0 {
        return Ok(Err(Reason::NothingLeft));
    }
    if rule.budget_left.is_some_and(|left| amount > left) {
        return Ok(Err(Reason::UsedUp));
    }
    let lines = shares.into_iter().enumerate().filter(|(_, share)| *share > 0).collect();
    Ok(Ok(Cut { base, amount, lines, lowered, free, over: over.min(amount) }))
}
