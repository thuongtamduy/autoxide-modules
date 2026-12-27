//! Một chương trình trên số còn lại của từng dòng: trừ bao nhiêu, ở dòng nào.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use autoxide_kernel::error::Error;
use modules_money::{Discount, Line, Money, Ratio, RoundingMode};

use super::{
    Basket, Benefit, CountBy, Cut, Lowered, Reason, Rule, State, Tier, TierPrice, covered, needs,
};
use crate::sums::{self, WHOLE, add, at_most, less, part, split};

/// Phần của từng dòng, cùng thứ tự và số dòng với giỏ.
type Shares = Vec<i64>;

/// Khoản giảm trước khi qua các trần.
struct Raw {
    base: i64,
    shares: Shares,
    /// Của "mua X tặng Y": đã qua trần của luật.
    set: Option<SetCut>,
}

/// Phần riêng của "mua X tặng Y".
struct SetCut {
    /// Tính vào hạn mức ở dòng nào.
    counted: Shares,
    /// Số món được tặng hẳn của từng dòng; rỗng khi món đó chỉ được giảm giá.
    given: Shares,
    free: i64,
    lowered: bool,
    over: i64,
}

impl Raw {
    fn new(base: i64, shares: Shares) -> Raw {
        Raw { base, shares, set: None }
    }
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
                shares[*at] = up_to(*off, basket.items[*at].quantity, state.left[*at]);
            }
            Ok(Raw::new(left_of(basket, state, &covered)?, shares))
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

/// `each` nhân `quantity`, nhiều nhất `most`: mức giảm khai lớn vô lý thì vẫn chỉ là cả dòng, không làm hỏng phép tính của cả giỏ.
fn up_to(each: i64, quantity: i64, most: i64) -> i64 {
    let whole = i128::from(each) * i128::from(quantity);
    i64::try_from(whole).map_or(most, |whole| whole.min(most))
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
    Ok(Raw::new(left_of(basket, state, lines)?, shares))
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
    let picked = pick(basket, &cheapest, free);
    let mut lines = covered.clone();
    lines.extend(gifts.iter().filter(|at| !covered.contains(at)));
    lines.sort_unstable();
    let set = if rule.benefit.is_gift() {
        gift(basket, rule, state, &covered, &picked, own, sets.saturating_mul(buy))?
    } else {
        cheaper_goods(basket, rule, state, &picked, percent)?
    };
    let base = left_of(basket, state, &lines)?;
    let value = add(currency, set.counted.iter().copied())?.min(base);
    let weights: Vec<i64> = lines.iter().map(|at| state.left[*at]).collect();
    let mut shares = vec![0; state.left.len()];
    for (at, share) in lines.iter().zip(split(currency, value, &weights)?) {
        shares[*at] = share;
    }
    Ok(Ok(Raw { base, shares, set: Some(SetCut { free, ..set }) }))
}

/// Lấy `wanted` món theo thứ tự `lines`: (dòng, số món).
fn pick(basket: &Basket, lines: &[usize], mut wanted: i64) -> Vec<(usize, i64)> {
    let mut picked = Vec::new();
    for at in lines {
        let units = wanted.min(basket.items[*at].quantity);
        if units <= 0 {
            break;
        }
        picked.push((*at, units));
        wanted -= units;
    }
    picked
}

/// Món tặng hẳn. Quà không được quá trần của luật trên giá trị các món phải mua để có nó, KHÔNG phải trên mọi món cùng loại trong giỏ: mua thêm một cái không làm quà đắt gấp đôi thành đúng luật.
fn gift(
    basket: &Basket,
    rule: &Rule,
    state: &State,
    covered: &[usize],
    picked: &[(usize, i64)],
    own: bool,
    bought: i64,
) -> Result<SetCut, Error> {
    let currency = basket.currency;
    let none = || vec![0; state.left.len()];
    let of = |amount: i64, (at, units): (usize, i64), mode: RoundingMode| {
        part(currency, amount, (units, basket.items[at].quantity), mode)
    };
    let (mut given, mut value) = (none(), 0);
    for one in picked {
        given[one.0] = one.1;
        value = add(currency, [value, of(state.left[one.0], *one, RoundingMode::HalfUp)?])?;
    }
    // Hàng phải mua là những món ĐẮT nhất, theo giá trước mọi đợt giảm.
    let price = |at: usize, other: usize| {
        i128::from(basket.items[at].normal) * i128::from(basket.items[other].quantity)
    };
    let mut dearest = covered.to_vec();
    dearest.sort_by(|a, b| price(*b, *a).cmp(&price(*a, *b)).then(a.cmp(b)));
    let earning = pick(basket, &dearest, bought);
    let mut normals = none();
    for one in &earning {
        normals[one.0] = of(basket.items[one.0].normal, *one, RoundingMode::HalfUp)?;
    }
    let (mut lowered, mut over, mut weights) = (false, 0, normals.clone());
    if let Some(cap) = rule.legal_cap {
        let fresh = earning.iter().all(|(at, _)| state.gifts[*at] == 0 && state.given[*at] == 0);
        let most = if fresh {
            // Trần trên tổng, không cộng các phần đã làm tròn xuống: quà vừa đúng hạn mức không hụt một đồng.
            at_most(currency, add(currency, normals.iter().copied())?, cap)?
        } else {
            for (at, _) in &earning {
                let item = &basket.items[*at];
                // Món đã tặng hẳn, ở đây hay ở chương trình trước, không phải hàng được mua.
                let free = state.given[*at] + if own { given[*at] } else { 0 };
                let paid = (*at, (item.quantity - free).max(0));
                let paid = of(item.normal, paid, RoundingMode::Down)?;
                let room = less(currency, at_most(currency, paid, cap)?, state.gifts[*at])?;
                weights[*at] = at_most(currency, normals[*at], cap)?.min(room.max(0));
            }
            add(currency, weights.iter().copied())?
        };
        if value > most && rule.enforce {
            (value, lowered) = (most, true);
        } else if value > most {
            (over, weights) = (less(currency, value, most)?, normals);
        }
    }
    Ok(SetCut { counted: split(currency, value, &weights)?, given, free: 0, lowered, over })
}

/// Món chỉ được giảm `percent`, vẫn thu tiền: là giảm GIÁ của chính món đó, nên trần của luật xét trên từng món được giảm.
fn cheaper_goods(
    basket: &Basket,
    rule: &Rule,
    state: &State,
    picked: &[(usize, i64)],
    percent: i32,
) -> Result<SetCut, Error> {
    let currency = basket.currency;
    let of = |amount: i64, (at, units): (usize, i64), mode: RoundingMode| {
        part(currency, amount, (units, basket.items[at].quantity), mode)
    };
    let prices = picked.iter().map(|one| of(state.left[one.0], *one, RoundingMode::HalfUp));
    let prices = prices.collect::<Result<Vec<i64>, Error>>()?;
    let share = (percent.into(), WHOLE.into());
    let value =
        part(currency, add(currency, prices.iter().copied())?, share, RoundingMode::HalfUp)?;
    let mut counted = vec![0; state.left.len()];
    let (mut lowered, mut over) = (false, 0);
    for (one, mut off) in picked.iter().zip(split(currency, value, &prices)?) {
        if let Some(cap) = rule.legal_cap {
            let room = of(state.room(basket, one.0, cap)?, *one, RoundingMode::Down)?;
            if off > room && rule.enforce {
                (off, lowered) = (room, true);
            } else if off > room {
                over = add(currency, [over, less(currency, off, room)?])?;
            }
        }
        counted[one.0] = off;
    }
    Ok(SetCut { counted, given: vec![0; state.left.len()], free: 0, lowered, over })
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
                    let left = state.left[*at];
                    let whole = up_to(price, basket.items[*at].quantity, left);
                    shares[*at] = less(currency, left, whole)?;
                }
            }
        }
        reached.extend(lines);
    }
    if reached.is_empty() {
        return Ok(Err(Reason::BuyMore));
    }
    let base = left_of(basket, state, &reached)?;
    Ok(Ok(Raw::new(base, shares)))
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
    let Raw { base, mut shares, set } = raw;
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
    let (mut law, mut over) = set.as_ref().map_or((false, 0), |set| (set.lowered, set.over));
    // "Mua X tặng Y" đã qua trần ở trên: chia tiền xuống cả bộ không biến phần của hàng phải mua thành giảm giá của nó.
    if let (Some(cap), None) = (rule.legal_cap, &set) {
        let wanted = add(currency, shares.iter().copied())?;
        let mut rooms = vec![0; shares.len()];
        let mut past = 0;
        for (at, share) in shares.iter_mut().enumerate().filter(|(_, share)| **share > 0) {
            rooms[at] = state.room(basket, at, cap)?;
            let room = rooms[at];
            if *share > room && rule.enforce {
                (*share, law) = (room, true);
            } else if *share > room {
                past = add(currency, [past, less(currency, *share, room)?])?;
            }
        }
        over = past;
        // Giảm một số tiền đã hứa: phần một dòng không nhận được thì dồn sang dòng còn chỗ. Giảm phần trăm thì không: dòng kia đã được đúng phần trăm của nó.
        if law && matches!(rule.benefit, Benefit::Amount(_)) {
            for (at, share) in shares.iter().enumerate() {
                rooms[at] = less(currency, rooms[at], *share)?;
            }
            let short = less(currency, wanted, add(currency, shares.iter().copied())?)?;
            let more = short.min(add(currency, rooms.iter().copied())?);
            for (share, more) in shares.iter_mut().zip(split(currency, more, &rooms)?) {
                *share = add(currency, [*share, more])?;
            }
            law = more < short;
        }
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
    let (counted, given, free) = match set {
        Some(set) => (split(currency, amount, &set.counted)?, set.given, set.free),
        None => (shares.clone(), Vec::new(), 0),
    };
    let some = |values: Shares| values.into_iter().enumerate().filter(|(_, one)| *one > 0);
    Ok(Ok(Cut {
        base,
        amount,
        lines: some(shares).collect(),
        counted: some(counted).collect(),
        given: some(given).collect(),
        lowered,
        free,
        over: over.min(amount),
    }))
}
