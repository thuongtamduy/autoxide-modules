//! Phép tính viết lại: mỗi món một giá, một hạn mức.
use super::*;

/// Một món.
#[derive(Clone, Debug)]
struct Unit {
    line: usize,
    normal: f64,
    list: f64,
    price: f64,
    free: bool,
}

/// Tính lại từng khoản trên từng món, theo lời của hợp đồng; trả số tiền từng khoản, dừng khi các món của một dòng không còn cùng giá.
fn by_unit(basket: &Basket, rules: &[Rule], order: &[usize]) -> Vec<f64> {
    let mut all: Vec<Unit> = Vec::new();
    for (line, i) in basket.items.iter().enumerate() {
        let n = i.quantity as f64;
        let one = Unit {
            line,
            normal: i.normal as f64 / n,
            list: i.amount as f64 / n,
            price: i.amount as f64 / n,
            free: false,
        };
        all.extend(vec![one; i.quantity as usize]);
    }
    let mut load = vec![0.0; basket.items.len()];
    // Số món mỗi dòng mà một chương trình trước đòi phải mua.
    let mut bound = vec![0_i64; basket.items.len()];
    let whole: f64 = all.iter().map(|u| u.list).sum();
    let mut room = basket.order_cap.map_or(f64::MAX, |c| (whole * f64::from(c) / 10_000.0).floor());
    let mut out = Vec::new();
    for at in order {
        let r = &rules[*at];
        let i = |u: &Unit| &basket.items[u.line];
        let inside = |u: &Unit| r.include.is_empty() || !i(u).tags.is_disjoint(&r.include);
        let is_gift = |u: &Unit| !i(u).tags.is_disjoint(&r.gifts);
        let needed: Vec<usize> = (0..all.len())
            .filter(|x| !all[*x].free && inside(&all[*x]) && !is_gift(&all[*x]))
            .collect();
        let mut wish = vec![0.0; all.len()];
        let mut mixed = false;
        let mut rooms_of: Vec<f64> = Vec::new();
        let mut set: Option<(Vec<usize>, Vec<usize>, f64)> = None;
        match &r.benefit {
            Benefit::Percent(p) => {
                needed.iter().for_each(|x| wish[*x] = all[*x].price * f64::from(*p) / 10_000.0)
            }
            Benefit::Amount(a) => {
                let sum: f64 = needed.iter().map(|x| all[*x].price).sum();
                needed.iter().for_each(|x| wish[*x] = all[*x].price * (*a as f64 / sum).min(1.0));
            }
            Benefit::AmountEach(a) => {
                needed.iter().for_each(|x| wish[*x] = all[*x].price.min(*a as f64))
            }
            Benefit::Tiers { by, steps } => {
                for x in &needed {
                    let same = |y: &&usize| match by {
                        CountBy::Variant => all[**y].line == all[*x].line,
                        CountBy::Product => i(&all[**y]).product_id == i(&all[*x]).product_id,
                        CountBy::All => true,
                    };
                    let n = needed.iter().filter(same).count() as i64;
                    if let Some(t) = steps.iter().rev().find(|t| n >= t.from) {
                        wish[*x] = match t.price {
                            TierPrice::Percent(p) => all[*x].price * f64::from(p) / 10_000.0,
                            TierPrice::Each(e) => (all[*x].price - e as f64).max(0.0),
                        };
                    }
                }
            }
            Benefit::BuyGet { buy, get, max_sets, .. } => {
                let own = r.gifts.is_empty();
                let size = if own { buy + get } else { *buy };
                let sets = (needed.len() as i64 / size).min(max_sets.unwrap_or(i64::MAX));
                let mut from: Vec<usize> = if own {
                    needed.clone()
                } else {
                    (0..all.len()).filter(|x| !all[*x].free && is_gift(&all[*x])).collect()
                };
                from.sort_by(|a, b| {
                    (all[*a].list - all[*b].list)
                        .total_cmp(&0.0)
                        .then(all[*b].price.total_cmp(&all[*a].price))
                        .then(all[*a].line.cmp(&all[*b].line))
                });
                // Món phải ở lại để quà đã tặng nhờ nó còn trong hạn mức.
                let mut keep: Vec<i64> = basket
                    .items
                    .iter()
                    .enumerate()
                    .map(|(l, i)| {
                        let half = i.normal as f64 / i.quantity as f64 * 0.5;
                        if load[l] == 0.0 { 0 } else { (load[l] / half - 1e-9).ceil() as i64 }
                    })
                    .collect();
                let mut gifts: Vec<usize> = Vec::new();
                for (l, keep) in keep.iter_mut().enumerate() {
                    let paid = all.iter().filter(|u| !u.free && u.line == l).count() as i64;
                    *keep = (paid - (*keep).max(bound[l])).max(0);
                }
                for x in from {
                    if (gifts.len() as i64) < sets * get && keep[all[x].line] > 0 {
                        keep[all[x].line] -= 1;
                        gifts.push(x);
                    }
                }
                let sets = (gifts.len() as i64 + get - 1) / get;
                let mut buys: Vec<usize> =
                    needed.iter().copied().filter(|x| !gifts.contains(x)).collect();
                // Món còn chở được nhiều quà nhất đứng trước.
                let left = |l: usize| {
                    let stay = buys.iter().filter(|x| all[**x].line == l).count() as f64;
                    let i = &basket.items[l];
                    (i.normal as f64 / i.quantity as f64 * 0.5 - load[l] / stay).max(0.0)
                };
                let left: Vec<f64> = (0..basket.items.len()).map(left).collect();
                buys.sort_by(|a, b| {
                    let (a, b) = (all[*a].line, all[*b].line);
                    left[b].total_cmp(&left[a]).then(a.cmp(&b))
                });
                buys.truncate((sets * buy) as usize);
                let market: f64 = gifts.iter().map(|x| all[*x].list).sum();
                let mut most = 0.0;
                let loaded = buys.iter().any(|x| load[all[*x].line] > 0.0);
                rooms_of = vec![0.0; basket.items.len()];
                for l in 0..basket.items.len() {
                    let mine = buys.iter().filter(|x| all[**x].line == l).count() as f64;
                    let stay = all
                        .iter()
                        .enumerate()
                        .filter(|(x, u)| !u.free && u.line == l && !gifts.contains(x))
                        .count() as f64;
                    let q = basket.items[l].normal as f64 / basket.items[l].quantity as f64 * 0.5;
                    rooms_of[l] = (mine * q).min(stay * q - load[l]).max(0.0);
                    most += rooms_of[l];
                }
                if !loaded {
                    rooms_of.clear();
                }
                let part = if market > most + 3.0 { most / market } else { 1.0 };
                gifts.iter().for_each(|x| wish[*x] = all[*x].price * part);
                set = Some((buys, gifts, part));
            }
            _ => unreachable!(),
        }
        let mut sum: f64 = wish.iter().sum();
        let full = sum;
        for most in [r.cap.map_or(f64::MAX, |c| c as f64), room] {
            if sum > most {
                wish.iter_mut().for_each(|w| *w *= most / sum);
                sum = most;
            }
        }
        let whole_gift = set.as_ref().is_some_and(|s| s.2 == 1.0) && (sum - full).abs() < 0.5;
        if !whole_gift {
            let mut rooms = vec![0.0; all.len()];
            for (x, w) in wish.iter_mut().enumerate().filter(|(_, w)| **w > 0.0) {
                rooms[x] = (all[x].price - all[x].normal * 0.5).max(0.0);
                *w = w.min(rooms[x]);
            }
            let short = sum - wish.iter().sum::<f64>();
            let spare: f64 = rooms.iter().zip(&wish).map(|(r, w)| r - w).sum();
            if matches!(r.benefit, Benefit::Amount(_)) && short > 0.0 && spare > 0.0 {
                let f = (short / spare).min(1.0);
                for (r, w) in rooms.iter().zip(wish.iter_mut()) {
                    *w += (r - *w) * f;
                }
            }
        }
        let sum: f64 = wish.iter().sum();
        room -= sum;
        if let Some((buys, gifts, _)) = &set {
            let value = if whole_gift { gifts.iter().map(|x| all[*x].list).sum() } else { sum };
            let worth: f64 = buys.iter().map(|x| all[*x].normal).sum();
            for (l, bound) in bound.iter_mut().enumerate() {
                let mine = buys.iter().filter(|x| all[**x].line == l).count() as i64;
                *bound = (*bound).max(mine);
            }
            let whole_room: f64 = rooms_of.iter().sum();
            if whole_room > 0.0 {
                for (l, r) in rooms_of.iter().enumerate() {
                    load[l] += value * r / whole_room;
                }
            } else {
                for x in buys {
                    load[all[*x].line] += value * all[*x].normal / worth;
                }
            }
            if whole_gift {
                gifts.iter().for_each(|x| all[*x].free = true);
            } else {
                mixed = true;
            }
        }
        if !whole_gift {
            all.iter_mut().zip(&wish).for_each(|(u, w)| u.price -= w);
        }
        out.push(sum);
        if mixed {
            break;
        }
    }
    out
}

/// Từng khoản tính trên từng món (mỗi món một giá, một hạn mức) phải ra đúng số của `goods`, trong vài đồng làm tròn.
#[test]
fn tung_mon() {
    let mut d = Dice(77);
    let (mut same, mut bad, mut shown) = (0, 0, String::new());
    for _ in 0..30_000 {
        let mut all = random_basket(&mut d, false);
        for i in &mut all.items {
            // Giá trước đợt chia hết: để làm tròn không che lỗi.
            i.normal = i.normal.max(i.amount) / i.quantity * i.quantity;
        }
        let lines = u128::try_from(all.items.len()).unwrap();
        let count = d.within(1, 4);
        let rules: Vec<Rule> = (1..=count)
            .map(|n| random_rule(&mut d, u128::try_from(n).unwrap(), lines, &[Some(5_000)], false))
            .collect();
        let done = cuts(&all, &rules);
        let order: Vec<usize> = done.iter().map(|o| o.0).collect();
        for (at, mine) in by_unit(&all, &rules, &order).into_iter().enumerate() {
            let slack = 6.0 + 4.0 * all.items.len() as f64;
            if (done[at].1.amount as f64 - mine).abs() > slack {
                bad += 1;
                if bad < 4 {
                    let goods: Vec<_> =
                        all.items.iter().map(|i| (i.quantity, i.amount, i.normal)).collect();
                    shown.push_str(&format!("\nkhoản {at}: {} so với {mine:.1}; {goods:?} trần đơn {:?}\n{:#?}\n{done:?}\n", done[at].1.amount, all.order_cap,
                        rules.iter().map(|r| format!("{:?} in{:?} g{:?} p{} cap{:?}", r.benefit, r.include.iter().map(|x| x.as_u128()).collect::<Vec<_>>(), r.gifts.iter().map(|x| x.as_u128()).collect::<Vec<_>>(), r.priority, r.cap)).collect::<Vec<_>>()));
                }
                break;
            }
            same += 1;
        }
    }
    assert!(bad == 0 && same > 20_000, "sai {bad}, đúng {same}{shown}");
}
