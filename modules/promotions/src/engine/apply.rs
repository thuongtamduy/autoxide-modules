//! Một chương trình trên số còn lại của từng dòng: trừ bao nhiêu, ở món nào.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use autoxide_kernel::error::Error;
use modules_money::{Discount, Line, Money, Ratio, RoundingMode};

use super::{
    Basket, Benefit, CountBy, Cut, Lowered, Reason, Rule, State, Tier, TierPrice, covered, needs,
    normal_of,
};
use crate::sums::{self, WHOLE, add, at_most, less, part, split};

/// Phần của từng dòng, cùng thứ tự và số dòng với giỏ.
type Shares = Vec<i64>;

/// (dòng, số món).
type Units = Vec<(usize, i64)>;

/// Khoản giảm trước khi qua các trần.
struct Raw {
    base: i64,
    shares: Shares,
    set: Option<Set>,
}

/// Phần riêng của "mua X tặng Y".
struct Set {
    bought: Units,
    reduced: Units,
    /// Giá trị quà tính vào từng dòng phải mua; `None`: món đó chỉ được giảm giá.
    gift: Option<Shares>,
    /// Quà bị hạn mức của luật hạ xuống.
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
    let covered = covered(basket, rule);
    let raw = match &rule.benefit {
        Benefit::Percent(share) => {
            let off = Discount::percent(ratio(*share)?).map_err(sums::unexpected)?;
            Ok(simple(basket, state, &covered, off)?)
        }
        Benefit::Amount(off) => {
            let off = Discount::amount(Money::new(*off, basket.currency));
            Ok(simple(basket, state, &covered, off.map_err(sums::unexpected)?)?)
        }
        Benefit::AmountEach(off) => {
            let mut shares = vec![0; state.price.len()];
            for at in &covered {
                shares[*at] = up_to(*off, state.paid(basket, *at), state.price[*at]);
            }
            Ok(Raw { base: left_of(basket, state, &covered)?, shares, set: None })
        }
        Benefit::BuyGet { buy, get, percent, max_sets } => {
            buy_get(basket, rule, state, &covered, (*buy, *get), *percent, *max_sets)?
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
    add(basket.currency, lines.iter().map(|at| state.price[*at]))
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
            amount: Money::new(state.price[*at], basket.currency),
            tax: basket.items[*at].tax,
        })
        .collect();
    let answer = basket.policy.total(&given, &[discount]).map_err(sums::unexpected)?;
    let mut shares = vec![0; state.price.len()];
    for (at, line) in lines.iter().zip(&answer.lines) {
        shares[*at] = line.discount.minor();
    }
    Ok(Raw { base: left_of(basket, state, lines)?, shares, set: None })
}

/// So đơn giá của hai dòng mà không chia: `a.0 / a.1` với `b.0 / b.1`.
fn unit_price(a: (i64, i64), b: (i64, i64)) -> Ordering {
    (i128::from(a.0) * i128::from(b.1)).cmp(&(i128::from(b.0) * i128::from(a.1)))
}

/// Lấy `wanted` món theo thứ tự `lines`, mỗi dòng nhiều nhất `most(dòng)` món.
fn pick(lines: &[usize], mut wanted: i64, most: impl Fn(usize) -> i64) -> Units {
    let mut picked = Vec::new();
    for at in lines {
        let units = wanted.min(most(*at));
        if units > 0 {
            picked.push((*at, units));
            wanted -= units;
        }
    }
    picked
}

fn count(units: &Units) -> i64 {
    units.iter().map(|(_, units)| units).sum()
}

fn units_at(units: &Units, at: usize) -> i64 {
    units.iter().find(|one| one.0 == at).map_or(0, |one| one.1)
}

/// Mua X tặng Y. Món được giảm là món RẺ nhất theo giá mọi người đang trả ([`Item::public_price`], trước các khoản giảm ở đây), lấy TRƯỚC: hạn mức của luật đo từ đó, chọn theo thước khác thì chọn phải món không giảm được mấy; hàng phải mua là những món đắt nhất trong số còn lại, nên không món nào vừa là hàng mua vừa là quà của chính nó.
fn buy_get(
    basket: &Basket,
    rule: &Rule,
    state: &State,
    covered: &[usize],
    (buy, get): (i64, i64),
    percent: i32,
    max_sets: Option<i64>,
) -> Result<Result<Raw, Reason>, Error> {
    let paid = |at: usize| state.paid(basket, at);
    let gift = rule.benefit.is_gift();
    // Món không phải trả đồng nào (hàng mẫu, hay đã được giảm hết) không phải hàng mua, và tặng nó thì người mua không được gì.
    let covered = match rule.is_at_cost() {
        true => state.clean(basket, rule)?,
        false => {
            let there = |at: &usize| state.price[*at] > 0 && !(gift && state.closed[*at]);
            covered.iter().copied().filter(there).collect()
        }
    };
    if covered.is_empty() {
        return Ok(Err(Reason::NothingLeft));
    }
    let own = rule.gifts.is_empty();
    let from: Vec<usize> = if own {
        covered.clone()
    } else {
        (0..basket.items.len()).filter(|at| rule.gives(&basket.items[*at])).collect()
    };
    let size = if own { buy.saturating_add(get) } else { buy };
    let there = covered.iter().map(|at| paid(*at)).sum::<i64>();
    let sets = (there / size.max(1)).min(max_sets.unwrap_or(i64::MAX));
    if sets == 0 {
        return Ok(Err(Reason::BuyMore));
    }
    if from.iter().all(|at| paid(*at) == 0) {
        return Ok(Err(Reason::GiftMissing));
    }
    // Bỏ dòng đã tặng hết TRƯỚC khi xếp: đơn giá của không món nào thì không so với ai được.
    // Món chỉ được giảm giá mà đợt giảm sẵn đã tới hạn mức của luật thì cũng bỏ qua: chọn nó thì người mua mất cả ưu đãi.
    let cap = rule.legal_cap.filter(|_| rule.enforce && !gift);
    let mut cheapest = Vec::with_capacity(from.len());
    for at in from.into_iter().filter(|at| paid(*at) > 0 && state.price[*at] > 0) {
        if cap.map_or(Ok(1), |cap| state.room(basket, at, cap))? > 0 {
            cheapest.push(at);
        }
    }
    let listed = |at: usize| (basket.items[at].public_price(), basket.items[at].quantity);
    // Mỗi món của dòng đã được các chương trình trước bớt bao nhiêu: tử, mẫu.
    let cut = |at: usize| {
        let (item, paid) = (&basket.items[at], i128::from(paid(at)));
        let (amount, count) = (i128::from(item.amount), i128::from(item.quantity));
        (amount * paid - i128::from(state.price[at]) * count, count * paid)
    };
    cheapest.sort_by(|a, b| {
        // Cùng giá bán thì lấy món còn nguyên giá.
        let ((one, of_one), (two, of_two)) = (cut(*a), cut(*b));
        unit_price(listed(*a), listed(*b)).then((one * of_two).cmp(&(two * of_one))).then(a.cmp(b))
    });
    let free = |at: usize| if gift { givable(basket, state, at) } else { paid(at) };
    let reduced = pick(&cheapest, sets.saturating_mul(get), free);
    if reduced.is_empty() {
        return Ok(Err(Reason::NothingLeft));
    }
    // Đủ quà cho mấy bộ thì chỉ cần hàng mua của chừng đó bộ.
    let sets = (count(&reduced) + get.max(1) - 1) / get.max(1);
    let left = |at: usize| (paid(at) - units_at(&reduced, at)).max(0);
    // Hàng mua là món còn chở được nhiều quà nhất, tính trên mỗi món: món đắt nhất, trừ phần quà của chương trình khác nó đang mang.
    let mut dearest = Vec::with_capacity(covered.len());
    for at in covered.iter().copied().filter(|at| left(*at) > 0) {
        let normal = normal_of(basket, at, left(at))?;
        let most =
            rule.legal_cap.map_or(Ok(normal), |cap| at_most(basket.currency, normal, cap))?;
        dearest.push((at, less(basket.currency, most, state.charged[at])?.max(0)));
    }
    dearest.sort_by(|a, b| unit_price((b.1, left(b.0)), (a.1, left(a.0))).then(a.0.cmp(&b.0)));
    let dearest: Vec<usize> = dearest.into_iter().map(|(at, _)| at).collect();
    let bought = pick(&dearest, sets.saturating_mul(buy), left);
    let mut lines: Vec<usize> = bought.iter().chain(&reduced).map(|one| one.0).collect();
    lines.sort_unstable();
    lines.dedup();
    let base = left_of(basket, state, &lines)?;
    let (shares, set) = if gift {
        free_goods(basket, rule, state, bought, reduced)?
    } else {
        cheaper_goods(basket, state, bought, reduced, percent)?
    };
    Ok(Ok(Raw { base, shares, set: Some(set) }))
}

/// Số món của dòng `at` còn tặng được: món mà chương trình trước đòi phải mua thì phải ở lại, đủ số, và đủ để quà nó đang mang không quá hạn mức.
fn givable(basket: &Basket, state: &State, at: usize) -> i64 {
    if state.closed[at] {
        return 0;
    }
    let kept = state.bound[at].max(state.loaded(basket, at));
    state.paid(basket, at).saturating_sub(kept).max(0)
}

/// Giá trị hiện giờ của các món `units`, theo dòng.
fn worth(basket: &Basket, state: &State, units: &Units) -> Result<Shares, Error> {
    let mut found = vec![0; state.price.len()];
    for (at, units) in units {
        let share = (*units, state.paid(basket, *at).max(1));
        found[*at] = part(basket.currency, state.price[*at], share, RoundingMode::HalfUp)?;
    }
    Ok(found)
}

/// Món tặng hẳn. Quà không được quá trần của luật trên giá trị các món phải mua để có nó, KHÔNG phải trên mọi món cùng loại trong giỏ: mua thêm một cái không làm quà đắt gấp đôi thành đúng luật.
/// Giá trị của quà là giá đang bán của nó (giá thị trường, Thông tư 39/2025 Điều 3 khoản 3), không phải phần còn lại sau các khoản giảm trước, cũng không phải giá riêng của
/// hạng hội viên.
fn free_goods(
    basket: &Basket,
    rule: &Rule,
    state: &State,
    bought: Units,
    reduced: Units,
) -> Result<(Shares, Set), Error> {
    let currency = basket.currency;
    let mut shares = worth(basket, state, &reduced)?;
    let mut market = 0;
    for (at, units) in &reduced {
        let item = &basket.items[*at];
        let own =
            part(currency, item.public_price(), (*units, item.quantity), RoundingMode::HalfUp)?;
        market = add(currency, [market, own])?;
    }
    let mut weights = vec![0; state.price.len()];
    for (at, units) in &bought {
        weights[*at] = normal_of(basket, *at, *units)?;
    }
    let (mut lowered, mut over, mut charged) = (false, 0, market);
    if let Some(cap) = rule.legal_cap {
        let most = if bought.iter().all(|(at, _)| state.charged[*at] == 0) {
            // Trần trên tổng, không cộng các phần đã làm tròn xuống: quà vừa đúng hạn mức không hụt một đồng.
            at_most(currency, add(currency, weights.iter().copied())?, cap)?
        } else {
            let mut rooms = vec![0; state.price.len()];
            for (at, _) in &bought {
                let paid = state.paid(basket, *at) - units_at(&reduced, *at);
                let whole = at_most(currency, normal_of(basket, *at, paid)?, cap)?;
                let left = less(currency, whole, state.charged[*at])?.max(0);
                rooms[*at] = at_most(currency, weights[*at], cap)?.min(left);
            }
            let most = add(currency, rooms.iter().copied())?;
            if rule.enforce {
                weights = rooms;
            }
            most
        };
        if market > most && rule.enforce {
            // Không tặng hẳn được thì món đó được bớt đúng phần còn trong hạn mức.
            for share in &mut shares {
                *share = part(currency, *share, (most, market), RoundingMode::Down)?;
            }
            (lowered, charged) = (true, most);
        } else if market > most {
            over = less(currency, market, most)?;
        }
    } else if let Some(cap) = rule.cost_cap {
        // Khai theo giá vốn mà giá vốn thật cũng quá trần: lời khai không đúng, nên về cách thường, theo giá đang bán. Con số nói ra (phần còn được bớt, phần vượt) đều tính từ giá đang bán,
        // không từ giá vốn: người đọc chỉ biết là quá hạn mức.
        let most = at_most(currency, add(currency, weights.iter().copied())?, cap)?;
        if declared_worth(basket, &reduced)? > most {
            if rule.enforce {
                for share in &mut shares {
                    *share = part(currency, *share, (most, market), RoundingMode::Down)?;
                }
                (lowered, charged) = (true, most);
            } else {
                over = less(currency, market, most)?;
            }
        }
    }
    let gift = split(currency, charged, &weights)?;
    Ok((shares, Set { bought, reduced, gift: Some(gift), lowered, over }))
}

/// Giá trị của quà khai theo giá vốn: mỗi món lấy số nhỏ hơn giữa giá vốn và giá đang bán (Thông tư 39/2025 Điều 3 khoản 3 cho chọn). Món không biết giá vốn thì tính 0, vì cửa
/// hàng đã tự khai: tổng này không bao giờ lớn hơn số thật, nên vượt trần thì chắc chắn là vượt.
fn declared_worth(basket: &Basket, reduced: &Units) -> Result<i64, Error> {
    let mut worth = 0;
    for (at, units) in reduced {
        let item = &basket.items[*at];
        let Some(cost) = item.cost else { continue };
        let own = cost.min(item.public_price());
        let own = part(basket.currency, own, (*units, item.quantity), RoundingMode::HalfUp)?;
        worth = add(basket.currency, [worth, own])?;
    }
    Ok(worth)
}

/// Món chỉ được giảm `percent`, vẫn thu tiền: là giảm GIÁ của chính món đó.
fn cheaper_goods(
    basket: &Basket,
    state: &State,
    bought: Units,
    reduced: Units,
    percent: i32,
) -> Result<(Shares, Set), Error> {
    let currency = basket.currency;
    let prices = worth(basket, state, &reduced)?;
    let share = (percent.into(), WHOLE.into());
    let whole = add(currency, prices.iter().copied())?;
    let value = part(currency, whole, share, RoundingMode::HalfUp)?;
    let shares = split(currency, value, &prices)?;
    Ok((shares, Set { bought, reduced, gift: None, lowered: false, over: 0 }))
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
    let mut shares = vec![0; state.price.len()];
    let mut reached = Vec::new();
    for lines in groups.into_values() {
        let count: i64 = lines.iter().map(|at| state.paid(basket, *at)).sum();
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
                    let left = state.price[*at];
                    let whole = up_to(price, state.paid(basket, *at), left);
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
    Ok(Ok(Raw { base, shares, set: None }))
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
    // Quà bị trần nào đó hạ xuống thì người mua vẫn trả một phần cho nó: từ đó nó là giảm GIÁ của món đó, theo trần của giảm giá.
    let given = set.as_ref().is_some_and(|set| set.gift.is_some()) && lowered.is_empty() && !law;
    let cap = if rule.benefit.is_gift() { rule.cut_cap } else { rule.legal_cap };
    if let (Some(cap), false) = (cap, given) {
        let wanted = add(currency, shares.iter().copied())?;
        let mut rooms = vec![0; shares.len()];
        // Phần trăm làm tròn nửa lên, trần làm tròn xuống: 50% của 99.999 lệch nhau một đồng. Vẫn hạ xuống, nhưng mọi dòng chỉ lệch chừng đó thì không gọi là vượt hạn mức.
        let (mut past, mut cut, mut beyond) = (0, false, false);
        for (at, share) in shares.iter_mut().enumerate().filter(|(_, share)| **share > 0) {
            rooms[at] = state.room(basket, at, cap)?;
            if let Some(set) = &set {
                // Chỉ vài món của dòng được giảm: trần xét trên chính các món đó.
                let units = (units_at(&set.reduced, at), state.paid(basket, at).max(1));
                rooms[at] = part(currency, rooms[at], units, RoundingMode::Down)?;
            }
            let room = rooms[at];
            beyond |= *share > room.saturating_add(1);
            if *share > room && rule.enforce {
                (*share, cut) = (room, true);
            } else if *share > room {
                past = add(currency, [past, less(currency, *share, room)?])?;
            }
        }
        // Phần quà vượt đã tính trên cả món quà; trần nào đó vừa hạ nó xuống thì chỉ phần còn lại mới vượt.
        if let Some(gift) = set.as_ref().and_then(|set| set.gift.as_ref()).filter(|_| over > 0) {
            let most = less(currency, add(currency, gift.iter().copied())?, over)?;
            over = less(currency, add(currency, shares.iter().copied())?, most)?.max(0);
        }
        if beyond {
            over = over.max(past);
        }
        // Giảm một số tiền đã hứa: phần một dòng không nhận được thì dồn sang dòng còn chỗ. Giảm phần trăm thì không: dòng kia đã được đúng phần trăm của nó.
        if cut && matches!(rule.benefit, Benefit::Amount(_)) {
            for (at, share) in shares.iter().enumerate() {
                rooms[at] = less(currency, rooms[at], *share)?;
            }
            let short = less(currency, wanted, add(currency, shares.iter().copied())?)?;
            let more = short.min(add(currency, rooms.iter().copied())?);
            for (share, more) in shares.iter_mut().zip(split(currency, more, &rooms)?) {
                *share = add(currency, [*share, more])?;
            }
            cut = more < short;
        }
        law |= cut && beyond;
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
    let some = |values: Shares| -> Units {
        values.into_iter().enumerate().filter(|(_, one)| *one > 0).collect()
    };
    let own = some(shares);
    let at_cost = rule.is_at_cost();
    let (bought, reduced, charged) = match set {
        // Quà tặng một phần: phần đã bớt là thứ tính vào hạn mức quà.
        Some(Set { bought, reduced, .. }) if rule.says_at_cost() => (bought, reduced, Vec::new()),
        Some(Set { bought, reduced, gift: Some(gift), .. }) => {
            let gift = if given { gift } else { split(currency, amount, &gift)? };
            (bought, reduced, some(gift))
        }
        Some(Set { bought, reduced, gift: None, .. }) => (bought, reduced, Vec::new()),
        None => (Vec::new(), Vec::new(), Vec::new()),
    };
    Ok(Ok(Cut {
        base,
        amount,
        lines: own.clone(),
        own,
        free: count(&reduced),
        given: if given { reduced.clone() } else { Vec::new() },
        reduced,
        closed: if at_cost { state.clean(basket, rule)? } else { Vec::new() },
        bought,
        charged,
        lowered,
        over: over.min(amount),
    }))
}
