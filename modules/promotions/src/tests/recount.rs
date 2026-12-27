//! Đơn ngẫu nhiên (hạt giống cố định) qua `orders` THẬT, từ đặt tới trả hết hàng, so với một phép tính viết lại độc lập: không dùng `engine`, không dùng `modules_money`.
use std::collections::BTreeSet;

use super::*;

struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u64) -> i64 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        i64::try_from((self.0 >> 33) % sides).unwrap()
    }
    fn within(&mut self, low: i64, high: i64) -> i64 {
        low + self.roll(u64::try_from(high - low + 1).unwrap())
    }
}

/// Nửa thì lên.
fn half_up(amount: i64, numerator: i64, denominator: i64) -> i64 {
    let (a, n, d) = (i128::from(amount), i128::from(numerator), i128::from(denominator));
    i64::try_from((2 * a * n + d) / (2 * d)).unwrap()
}

/// Phần dư lớn nhất; bằng nhau thì trọng số lớn hơn, rồi thuế thấp hơn, rồi ID nhỏ hơn.
fn spread(amount: i64, weights: &[(usize, i64)], lines: &[Row]) -> Vec<(usize, i64)> {
    let whole: i128 = weights.iter().map(|one| i128::from(one.1)).sum();
    if whole == 0 {
        return Vec::new();
    }
    let mut parts: Vec<(usize, i128, i128, i64)> = weights
        .iter()
        .map(|(at, weight)| {
            let exact = i128::from(amount) * i128::from(*weight);
            (*at, exact / whole, exact % whole, *weight)
        })
        .collect();
    let left = i128::from(amount) - parts.iter().map(|one| one.1).sum::<i128>();
    parts.sort_by_key(|(at, _, rest, weight)| (-rest, -weight, lines[*at].tax, lines[*at].id));
    for one in parts.iter_mut().take(usize::try_from(left).unwrap()) {
        one.1 += 1;
    }
    parts.into_iter().map(|(at, share, ..)| (at, i64::try_from(share).unwrap())).collect()
}

#[derive(Debug, Clone)]
struct Row {
    id: Uuid,
    count: i64,
    amount: i64,
    normal: i64,
    listed: bool,
    /// Phần nghìn thuế, chỉ để xếp thứ tự (-1: không thuế).
    tax: i64,
}

#[derive(Debug, Clone)]
enum Kind {
    Percent(i64),
    Amount(i64),
    Each(i64),
    Pair { buy: i64, get: i64, share: i64 },
    Steps { from: i64, share: i64, more: i64, price: i64 },
    Fee(i64),
    FeeAmount(i64),
}

#[derive(Debug, Clone)]
struct Plan {
    kind: Kind,
    only: Option<Vec<Uuid>>,
    priority: i64,
    cap: Option<i64>,
    least: i64,
    price_lists: bool,
    program: String,
}

impl Plan {
    fn body(&self, number: usize) -> Value {
        let share = |of: i64| format!("{}.{:02}", of / 100, of % 100);
        let mut benefit = match &self.kind {
            Kind::Percent(of) => json!({"kind": "percent", "percent": share(*of)}),
            Kind::Amount(of) => json!({"kind": "amount", "percent": null, "amount_minor": of}),
            Kind::Each(of) => json!({"kind": "amount_each", "percent": null, "amount_minor": of}),
            Kind::Pair { buy, get, share: of } => {
                json!({"kind": "buy_get", "percent": share(*of), "buy_quantity": buy, "get_quantity": get})
            }
            Kind::Steps { from, share: of, more, price } => {
                json!({"kind": "tiers", "percent": null, "tiers": [{"from_quantity": from, "percent": share(*of)}, {"from_quantity": more, "price_minor": price}]})
            }
            Kind::Fee(of) => json!({"kind": "shipping_percent", "percent": share(*of)}),
            Kind::FeeAmount(of) => {
                json!({"kind": "shipping_amount", "percent": null, "amount_minor": of})
            }
        };
        if let Some(cap) = self.cap {
            benefit["max_discount_minor"] = json!(cap);
        }
        let only: Option<Vec<Value>> = self
            .only
            .as_ref()
            .map(|all| all.iter().map(|one| json!({"kind": "variant", "id": one})).collect());
        let mut body = json!({"title": format!("KM {number}"), "priority": self.priority, "min_amount_minor": self.least, "with_price_lists": self.price_lists, "include": only.unwrap_or_default()});
        body["benefit"] = benefit;
        body
    }
}

/// Từng chương trình trừ bao nhiêu trên từng dòng.
type Cuts = Vec<(usize, Units)>;
/// Theo dòng: số món, hay số tiền.
type Units = Vec<(usize, i64)>;

/// (trừ trên từng dòng của từng chương trình trên hàng, trừ trên phí của từng chương trình).
fn model(rows: &[Row], plans: &[Plan], fee: i64) -> (Cuts, Option<(usize, i64)>) {
    // Sổ hàng: mỗi dòng còn phải trả bao nhiêu, cho mấy món; và giá trị quà tính vào nó.
    let mut price: Vec<i64> = rows.iter().map(|row| row.amount).collect();
    let mut paid: Vec<i64> = rows.iter().map(|row| row.count).collect();
    let mut gifts = vec![0; rows.len()];
    // Số món mà một chương trình trước đòi phải mua.
    let mut needed = vec![0; rows.len()];
    let flat: Vec<Row> = rows.iter().map(|row| Row { tax: 0, ..row.clone() }).collect();
    let regular = |at: usize, units: i64| rows[at].normal * units / rows[at].count;
    let mut taken: Cuts = Vec::new();
    // Chương trình bị một trần hạ xuống.
    let mut lowered = BTreeSet::new();
    // Bộ của từng "mua X tặng Y": (vị trí trong `taken`, món phải mua, món được giảm, có tặng hẳn không).
    let mut sets: Vec<(usize, Units, Units, bool)> = Vec::new();
    let is_line = |plan: &Plan| {
        plan.only.is_some()
            || matches!(plan.kind, Kind::Each(_) | Kind::Pair { .. } | Kind::Steps { .. })
    };
    let covered = |plan: &Plan| -> Vec<usize> {
        (0..rows.len())
            .filter(|at| plan.price_lists || !rows[*at].listed)
            .filter(|at| plan.only.as_ref().is_none_or(|only| only.contains(&rows[*at].id)))
            .collect()
    };
    let enough = |plan: &Plan, mine: &[usize]| {
        !mine.is_empty() && mine.iter().map(|at| rows[*at].amount).sum::<i64>() >= plan.least
    };
    let mut order: Vec<usize> = (0..plans.len()).collect();
    order.sort_by_key(|at| (!is_line(&plans[*at]), plans[*at].priority, *at));
    for at in &order {
        let plan = &plans[*at];
        let mine = covered(plan);
        if !enough(plan, &mine) {
            continue;
        }
        let weights: Units = mine.iter().map(|one| (*one, price[*one])).collect();
        let whole: i64 = weights.iter().map(|one| one.1).sum();
        // Giảm giá được tới đâu mà món phải trả tiền không dưới nửa giá.
        let room = |one: usize| (price[one] - (regular(one, paid[one]) + 1) / 2).max(0);
        let mut set: Option<(Units, Units, Units)> = None;
        let mut off: Units = match &plan.kind {
            Kind::Fee(_) | Kind::FeeAmount(_) => continue,
            Kind::Percent(share) => spread(half_up(whole, *share, 10_000), &weights, rows),
            Kind::Amount(most) => spread(whole.min(*most), &weights, rows),
            Kind::Each(each) => {
                mine.iter().map(|one| (*one, price[*one].min(each * paid[*one]))).collect()
            }
            Kind::Steps { from, share, more, price: each } => mine
                .iter()
                .map(|one| {
                    let off = if paid[*one] >= *more {
                        (price[*one] - each * paid[*one]).max(0)
                    } else if paid[*one] >= *from {
                        half_up(price[*one], *share, 10_000)
                    } else {
                        0
                    };
                    (*one, off)
                })
                .collect(),
            Kind::Pair { buy, get, share } => {
                let free = *share == 10_000;
                let many = mine.iter().map(|one| paid[*one]).sum::<i64>() / (buy + get);
                let cross = |a: (i64, i64), b: (i64, i64)| {
                    (i128::from(a.0) * i128::from(b.1)).cmp(&(i128::from(b.0) * i128::from(a.1)))
                };
                let take =
                    |from: &[usize], mut wanted: i64, most: &dyn Fn(usize) -> i64| -> Units {
                        let mut taken = Vec::new();
                        for one in from {
                            let own = wanted.min(most(*one));
                            if own > 0 {
                                taken.push((*one, own));
                                wanted -= own;
                            }
                        }
                        taken
                    };
                let mut cheap: Vec<usize> = mine
                    .iter()
                    .copied()
                    .filter(|one| paid[*one] > 0 && (free || room(*one) > 0))
                    .collect();
                cheap.sort_by(|a, b| {
                    cross((rows[*a].amount, rows[*a].count), (rows[*b].amount, rows[*b].count))
                        .then(cross((price[*b], paid[*b]), (price[*a], paid[*a])))
                        .then(rows[*a].id.cmp(&rows[*b].id))
                });
                // Hàng đang mang quà của chương trình khác phải ở lại đủ để quà đó không quá nửa giá của nó.
                let spare = |one: usize| {
                    let mut most = paid[one];
                    while free
                        && most > 0
                        && 2 * gifts[one] * rows[one].count > rows[one].normal * (paid[one] - most)
                    {
                        most -= 1;
                    }
                    if free { most.min(paid[one] - needed[one]) } else { paid[one] }
                };
                let reduced = take(&cheap, many * get, &spare);
                let count: i64 = reduced.iter().map(|one| one.1).sum();
                if count == 0 {
                    continue;
                }
                let gone =
                    |one: usize| reduced.iter().find(|two| two.0 == one).map_or(0, |two| two.1);
                // Còn chở được bao nhiêu quà trên mỗi món.
                let left = |one: usize| {
                    let stay = paid[one] - gone(one);
                    let half = if free { 2 } else { 1 };
                    ((regular(one, stay) / half - gifts[one]).max(0), stay)
                };
                let mut dear: Vec<usize> =
                    mine.iter().copied().filter(|one| left(*one).1 > 0).collect();
                dear.sort_by(|a, b| cross(left(*b), left(*a)).then(rows[*a].id.cmp(&rows[*b].id)));
                let sets = (count + get - 1) / get;
                let bought = take(&dear, sets * buy, &|one| paid[one] - gone(one));
                let now: Units = reduced
                    .iter()
                    .map(|(one, own)| (*one, half_up(price[*one], *own, paid[*one])))
                    .collect();
                if free {
                    let market: i64 = reduced
                        .iter()
                        .map(|(one, own)| half_up(rows[*one].amount, *own, rows[*one].count))
                        .sum();
                    let mut worth: Units =
                        bought.iter().map(|(one, own)| (*one, regular(*one, *own))).collect();
                    let most = if bought.iter().all(|one| gifts[one.0] == 0) {
                        worth.iter().map(|one| one.1).sum::<i64>() / 2
                    } else {
                        for (one, value) in &mut worth {
                            let left = regular(*one, paid[*one] - gone(*one)) / 2 - gifts[*one];
                            *value = (*value / 2).min(left.max(0));
                        }
                        worth.iter().map(|one| one.1).sum()
                    };
                    if market <= most {
                        set = Some((bought, reduced, spread(market, &worth, &flat)));
                        now
                    } else {
                        set = Some((bought, reduced, spread(most, &worth, &flat)));
                        lowered.insert(*at);
                        now.into_iter()
                            .map(|(one, value)| {
                                let part =
                                    i128::from(value) * i128::from(most) / i128::from(market);
                                (one, i64::try_from(part).unwrap())
                            })
                            .collect()
                    }
                } else {
                    let value = half_up(now.iter().map(|one| one.1).sum(), *share, 10_000);
                    set = Some((bought, reduced, Vec::new()));
                    spread(value, &now, &flat)
                }
            }
        };
        let sum: i64 = off.iter().map(|one| one.1).sum();
        if let Some(cap) = plan.cap.filter(|cap| *cap < sum) {
            // Chia trần theo phần đã tính; bằng nhau thì dòng đứng trước.
            off = spread(cap, &off.clone(), &flat);
            lowered.insert(*at);
        }
        let gift = matches!(plan.kind, Kind::Pair { share: 10_000, .. });
        let free = gift && !lowered.contains(at);
        if !free {
            let part = |one: usize| match &set {
                None => room(one),
                Some((_, reduced, _)) => {
                    let own = reduced.iter().find(|two| two.0 == one).map_or(0, |two| two.1);
                    room(one) * own / paid[one].max(1)
                }
            };
            let wanted: i64 = off.iter().map(|one| one.1).sum();
            for (one, share) in &mut off {
                *share = (*share).min(part(*one));
            }
            let short = wanted - off.iter().map(|one| one.1).sum::<i64>();
            if short > 0 && matches!(plan.kind, Kind::Amount(_)) {
                let rooms: Units =
                    off.iter().map(|(one, share)| (*one, part(*one) - share)).collect();
                let more = short.min(rooms.iter().map(|one| one.1).sum());
                for (one, more) in spread(more, &rooms, &flat) {
                    off.iter_mut().find(|two| two.0 == one).unwrap().1 += more;
                }
            }
        }
        off.retain(|one| one.1 > 0);
        off.sort_unstable();
        if off.is_empty() {
            continue;
        }
        for (one, share) in &off {
            price[*one] -= share;
        }
        if let Some((bought, reduced, charged)) = set {
            let total: i64 = off.iter().map(|one| one.1).sum();
            let charged = if free || !gift { charged } else { spread(total, &charged, &flat) };
            for (one, value) in charged {
                gifts[one] += value;
            }
            for (one, own) in &bought {
                needed[*one] = needed[*one].max(*own);
            }
            if free {
                for (one, own) in &reduced {
                    paid[*one] -= own;
                }
            }
            sets.push((taken.len(), bought, reduced, free));
        }
        taken.push((*at, off));
    }
    // Chia tiền của từng bộ xuống các món trong bộ, theo giá cuối cùng.
    let mut net = price.clone();
    for (at, bought, reduced, free) in sets {
        let own = taken[at].1.clone();
        let total: i64 = own.iter().map(|one| one.1).sum();
        let of =
            |all: &Units, one: usize| all.iter().find(|two| two.0 == one).map_or(0, |two| two.1);
        let weights: Units = (0..rows.len())
            .map(|one| {
                let units = of(&bought, one) + if free { 0 } else { of(&reduced, one) };
                let mine = match paid[one] {
                    0 => 0,
                    all => net[one] * units.min(all) / all,
                };
                (one, of(&own, one) + mine)
            })
            .filter(|one| one.1 > 0)
            .collect();
        let mut shares = spread(total, &weights, &flat);
        for (one, off) in &own {
            net[*one] += off;
        }
        for (one, share) in &shares {
            net[*one] -= share;
        }
        shares.retain(|one| one.1 > 0);
        shares.sort_unstable();
        taken[at].1 = shares;
    }
    let mut best: Option<(usize, i64)> = None;
    for at in order {
        let plan = &plans[at];
        let mine = covered(plan);
        let off = match plan.kind {
            Kind::Fee(share) => half_up(fee, share, 10_000),
            Kind::FeeAmount(off) => off.min(fee),
            _ => continue,
        };
        if !enough(plan, &mine) {
            continue;
        }
        let room = mine.iter().map(|one| regular(*one, paid[*one])).sum::<i64>() / 2
            - mine.iter().map(|one| gifts[*one]).sum::<i64>();
        let off = off.min(plan.cap.unwrap_or(i64::MAX)).min(room.max(0));
        if off > 0 && best.is_none_or(|(_, most)| off > most) {
            best = Some((at, off));
        }
    }
    (taken, best)
}

async fn rounds(test: &TestDatabase, seed: u64) {
    let store = store(test).await;
    let mut dice = Dice(seed);
    let a = store.goods("A", 33_333).await;
    let b = store.goods_with("B", 54_001, json!({"tax_category": "vat.standard"})).await.1;
    let c = store.goods_with("C", 7_777, json!({"tax_category": "vat.reduced"})).await.1;
    let d = store.goods_with("D", 101_010, json!({"tax_category": "vat.not_subject"})).await.1;
    let body = json!({"kind": "bundle", "tax_category": "vat.standard", "translations": [{"locale": "vi", "name": "Bộ"}], "variants": [{"sku": "BO", "price": {"amount_minor": 120_007}}]});
    let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
    let set = id(&made["variants"][0]);
    let inside = json!({"components": [{"variant_id": a, "quantity": 1}, {"variant_id": b, "quantity": 1}, {"variant_id": c, "quantity": 3}]});
    let uri = format!("/catalog/products/{}", id(&made));
    ok(&store, "boss", "PUT", &format!("{uri}/variants/{set}/components"), Some(inside)).await;
    ok(&store, "boss", "POST", &format!("{uri}/put-on-sale"), None).await;
    let list = money::group_prices(&store).await;
    let price = json!({"price_list_id": list, "tax_included": false, "items": [{"variant_id": a, "amount_minor": 27_777}, {"variant_id": b, "amount_minor": 45_001}]});
    ok(&store, "boss", "POST", "/catalog/price-changes", Some(price)).await;
    store.clock().advance(Duration::from_mins(5));
    // D đang giảm từ 101.010 còn 77.777.
    let sale = json!({"org_id": root(&store).as_uuid(), "ends_at": "2026-08-31T00:00:00Z", "items": [{"variant_id": d, "amount_minor": 77_777}]});
    ok(&store, "boss", "POST", "/catalog/price-changes", Some(sale)).await;
    store.clock().advance(Duration::from_mins(5));
    drain(&store).await;
    let all = [&a, &b, &c, &d, &set];
    let (mut applied, mut dropped) = (0, 0);
    for round in 0..14 {
        let who = if round % 2 == 0 { "" } else { "lan" };
        let mut wanted: Vec<(&str, i64)> = Vec::new();
        for one in all {
            if dice.roll(3) > 0 {
                wanted.push((one, dice.within(1, 7)));
            }
        }
        if wanted.is_empty() {
            wanted.push((&a, 3));
        }
        let cart = match who {
            "" => Some(store.guest_cart(&wanted).await),
            _ => {
                store.fills(who, &wanted).await;
                None
            }
        };
        let plain = store.quote(who, cart.as_deref(), json!({})).await;
        assert_eq!(minor(&plain, "discount_minor"), 0);
        let rows: Vec<Row> = plain["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| {
                let (id, count, amount) = (
                    text(&line["variant_id"]),
                    minor(line, "quantity"),
                    minor(line, "amount_minor"),
                );
                let listed = who == "lan" && (id == a || id == b);
                let public = [33_333, 54_001, 7_777, 77_777, 120_007]
                    [all.iter().position(|one| **one == id).unwrap()]
                    * count;
                if listed {
                    assert!(amount < public)
                } else {
                    assert_eq!(amount, public)
                }
                Row {
                    normal: if id == d { 101_010 * count } else { amount },
                    tax: if id == a {
                        80
                    } else if id == b {
                        100
                    } else if id == c {
                        50
                    } else {
                        -1
                    },
                    id: uuid(&id),
                    count,
                    amount,
                    listed,
                }
            })
            .collect();
        let mut plans = Vec::new();
        for number in 0..usize::try_from(dice.within(1, 5)).unwrap() {
            let share = |dice: &mut Dice, most: i64| dice.within(1, most);
            let kind = match dice.roll(8) {
                0 | 1 => Kind::Percent(share(&mut dice, 5_000)),
                2 => Kind::Amount(dice.within(1, 300_000)),
                3 => Kind::Each(dice.within(1, 30_000)),
                4 => {
                    // Tặng hẳn thì phải mua ít nhất gấp đôi; giảm giá món tiếp theo thì nhiều nhất nửa giá. Hơn nữa là không bật được.
                    let (buy, get) = (dice.within(2, 4), dice.within(1, 2));
                    let free = buy >= 2 * get && dice.roll(2) == 0;
                    let share = if free { 10_000 } else { share(&mut dice, 5_000) };
                    Kind::Pair { buy, get, share }
                }
                5 => Kind::Steps {
                    from: 2,
                    share: share(&mut dice, 5_000),
                    more: 5,
                    price: dice.within(1, 60_000),
                },
                6 => Kind::Fee(share(&mut dice, 5_000)),
                _ => Kind::FeeAmount(dice.within(1, 40_000)),
            };
            let only = (dice.roll(2) == 0).then(|| {
                let mut some: Vec<Uuid> =
                    all.iter().filter(|_| dice.roll(2) == 0).map(|one| uuid(one)).collect();
                if some.is_empty() {
                    some.push(uuid(&a));
                }
                some
            });
            let fixed = matches!(kind, Kind::Amount(_) | Kind::FeeAmount(_));
            let mut plan = Plan {
                kind,
                only,
                priority: dice.within(0, 3),
                cap: (!fixed && dice.roll(3) == 0).then(|| dice.within(1, 60_000)),
                least: if dice.roll(3) == 0 { dice.within(0, 500_000) } else { 0 },
                price_lists: dice.roll(2) == 0,
                program: String::new(),
            };
            plan.program = store.runs(plan.body(number)).await;
            plans.push(plan);
        }
        let (mut goods, mut fee) = model(&rows, &plans, 30_000);
        let order = store.checks_out(who, cart.as_deref(), json!({})).await;
        let seen = store.seen(&order).await;
        // Khoản đứng trước mà chiếm chỗ của khoản sau lợi hơn thì bị bỏ ra: lúc đó tổng phải nhiều hơn khi dùng mọi khoản, và đúng bằng phép tính chỉ với những khoản còn lại.
        let labels: Vec<String> =
            seen["discounts"].as_array().unwrap().iter().map(|one| text(&one["label"])).collect();
        let sum = |goods: &[(usize, Vec<(usize, i64)>)]| -> i64 {
            goods.iter().flat_map(|one| &one.1).map(|one| one.1).sum()
        };
        if goods.iter().any(|(at, _)| !labels.contains(&format!("KM {at}"))) {
            let kept = |plan: &Plan, at: usize| {
                let fee = matches!(plan.kind, Kind::Fee(_) | Kind::FeeAmount(_));
                fee || labels.contains(&format!("KM {at}"))
            };
            // Bỏ một chương trình mà giữ số thứ tự: cho nó đòi giá trị đơn không giỏ nào tới.
            let fewer: Vec<Plan> = plans
                .iter()
                .enumerate()
                .map(|(at, plan)| Plan {
                    least: if kept(plan, at) { plan.least } else { i64::MAX },
                    ..plan.clone()
                })
                .collect();
            let whole = sum(&goods);
            (goods, fee) = model(&rows, &fewer, 30_000);
            assert!(sum(&goods) > whole, "bỏ khoản mà không lợi hơn: {goods:?}\n{seen:#}");
            dropped += 1;
        }
        let place =
            || format!("vòng {round}\n{rows:#?}\n{plans:#?}\nmẫu {goods:?} {fee:?}\nđơn {seen:#}");
        let expected: Vec<(String, i64, bool)> = goods
            .iter()
            .map(|(at, off)| (format!("KM {at}"), off.iter().map(|one| one.1).sum(), false))
            .chain(fee.iter().map(|(at, off)| (format!("KM {at}"), *off, true)))
            .collect();
        let found: Vec<(String, i64, bool)> = seen["discounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| {
                (text(&one["label"]), minor(one, "amount_minor"), one["on_shipping"] == true)
            })
            .collect();
        assert_eq!(found, expected, "{}", place());
        applied += found.len();
        // Từng dòng.
        for line in seen["lines"].as_array().unwrap() {
            let id = uuid(&text(&line["variant_id"]));
            let at = rows.iter().position(|row| row.id == id).unwrap();
            let off: i64 = goods
                .iter()
                .flat_map(|(_, off)| off)
                .filter(|one| one.0 == at)
                .map(|one| one.1)
                .sum();
            assert_eq!(
                (
                    minor(line, "amount_minor"),
                    minor(line, "discount_minor"),
                    minor(line, "total_minor")
                ),
                (rows[at].amount, off, rows[at].amount - off),
                "{}",
                place()
            );
            assert!(minor(line, "total_minor") >= 0);
            let parts = line["parts"].as_array().unwrap();
            for name in ["amount_minor", "discount_minor", "total_minor", "net_minor", "tax_minor"]
            {
                assert_eq!(
                    parts.iter().map(|part| minor(part, name)).sum::<i64>(),
                    minor(line, name),
                    "{}",
                    place()
                );
            }
            assert!(
                parts
                    .iter()
                    .all(|part| minor(part, "total_minor") >= 0
                        && minor(part, "discount_minor") >= 0)
            );
        }
        // Tổng, thuế theo từng mức.
        let shipping = 30_000 - fee.map_or(0, |one| one.1);
        let due = rows.iter().map(|row| row.amount).sum::<i64>()
            - goods.iter().flat_map(|one| &one.1).map(|one| one.1).sum::<i64>()
            + shipping;
        let amounts = &seen["amounts"];
        assert_eq!(
            (minor(amounts, "shipping_minor"), minor(amounts, "total_minor")),
            (shipping, due),
            "{}",
            place()
        );
        let mut by_rate: BTreeMap<String, i64> = BTreeMap::new();
        for part in seen["lines"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|line| line["parts"].as_array().unwrap())
        {
            *by_rate.entry(text(&part["tax_rate"])).or_default() += minor(part, "total_minor");
        }
        *by_rate.entry("8%".to_owned()).or_default() += shipping;
        let tax: i64 = by_rate
            .iter()
            .map(|(rate, gross)| match rate.as_str() {
                "8%" => half_up(*gross, 8, 108),
                "10%" => half_up(*gross, 10, 110),
                "5%" => half_up(*gross, 5, 105),
                _ => 0,
            })
            .sum();
        assert_eq!(
            (minor(amounts, "tax_minor"), minor(amounts, "net_minor")),
            (tax, due - tax),
            "{by_rate:?}\n{}",
            place()
        );
        for (at, plan) in plans.iter().enumerate() {
            let own: i64 = goods
                .iter()
                .filter(|one| one.0 == at)
                .flat_map(|one| &one.1)
                .map(|one| one.1)
                .sum::<i64>()
                + fee.filter(|one| one.0 == at).map_or(0, |one| one.1);
            assert_eq!(
                counted(&store, &plan.program).await,
                (i64::from(own > 0), own),
                "{}",
                place()
            );
            ok(
                &store,
                "boss",
                "POST",
                &format!("/promotions/programs/{}/end", plan.program),
                Some(json!({"reason": "other"})),
            )
            .await;
        }
        // Giảm tay sau đó, giao, trả từng món tới hết: hoàn đúng số đã trả.
        let mut total = due;
        if dice.roll(2) == 0 {
            let less = json!({"discount": {"percent": "3.21", "label": "x"}, "shipping_fee_minor": shipping / 2});
            total = minor(
                &ok(
                    &store,
                    "boss",
                    "POST",
                    &format!("/orders/{}/lower-price", id(&order)),
                    Some(less),
                )
                .await,
                "total_minor",
            );
            let off = rows.iter().map(|row| row.amount).sum::<i64>()
                - goods.iter().flat_map(|one| &one.1).map(|one| one.1).sum::<i64>();
            assert_eq!(total, off - half_up(off, 321, 10_000) + shipping / 2, "{}", place());
        }
        for step in ["confirm", "ship", "deliver"] {
            store.step(&order, step).await;
        }
        let parts: Vec<(String, i64)> = seen["lines"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|line| line["parts"].as_array().unwrap())
            .map(|part| (id(part), minor(part, "quantity")))
            .collect();
        let (mut back, mut key) = (0, 0);
        for (at, (part, count)) in parts.iter().enumerate() {
            let first = dice.within(0, *count);
            for take in [first, count - first] {
                if take == 0 {
                    continue;
                }
                key += 1;
                let last = at + 1 == parts.len();
                let body = json!({"order_id": id(&order), "key": key.to_string(), "reason": "defective", "lines": [{"part_id": part, "quantity": take}]});
                let made = id(&ok(&store, "boss", "POST", "/orders/returns", Some(body)).await);
                let ship =
                    last && (take == *count || back < 0 || first == 0 || take == count - first);
                let got = ok(&store, "boss", "POST", &format!("/orders/returns/{made}/receive"), Some(json!({"refund_shipping": ship && key > 0 && last && (take != first || first == *count)}))).await;
                back += minor(&got, "total_minor");
            }
        }
        let after = store.seen(&order).await;
        assert!(minor(&after["amounts"], "returned_minor") <= total, "{}", place());
        let fee_left = minor(&after["amounts"], "shipping_minor");
        let returned = minor(&after["amounts"], "returned_minor");
        assert!(
            returned == total || returned == total - fee_left,
            "{returned} {total} {fee_left}\n{}",
            place()
        );
    }
    assert!(applied > 10 && dropped < 3, "{applied} {dropped}");
    audit_tenant(&store.default_tenant()).await;
}

#[tokio::test]
async fn don_ngau_nhien_1() {
    TestDatabase::run(async |test| rounds(test, 11).await).await.unwrap();
}
#[tokio::test]
async fn don_ngau_nhien_2() {
    TestDatabase::run(async |test| rounds(test, 20_261_226).await).await.unwrap();
}
#[tokio::test]
async fn don_ngau_nhien_3() {
    TestDatabase::run(async |test| rounds(test, 777).await).await.unwrap();
}
