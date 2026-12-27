//! Quà chồng lên quà, quà khai theo giá vốn, chương trình chỉ có ích khi đứng sau chương trình khác; và giỏ ngẫu nhiên so với việc thử mọi bộ.
use std::collections::BTreeSet;

use autoxide_kernel::currency::Currency;
use modules_money::{RuleBook, TaxTreatment};
use uuid::Uuid;

use crate::engine::{
    Basket, Benefit, CountBy, Cut, Item, Reason, Rule, Tier, TierPrice, goods, shipping,
};

fn key(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn set(ids: &[u128]) -> BTreeSet<Uuid> {
    ids.iter().map(|n| key(*n)).collect()
}
fn item(n: u128, quantity: i64, unit: i64, normal: i64) -> Item {
    Item {
        variant_id: key(n),
        product_id: key(500 + n),
        quantity,
        amount: unit * quantity,
        normal: normal * quantity,
        from_price_list: false,
        tax: TaxTreatment::NotSubject,
        tags: set(&[n, 500 + n]),
        promotable: true,
    }
}
fn basket(items: Vec<Item>) -> Basket {
    let day = autoxide_kernel::time::Date::parse_from_str("2026-08-20", "%Y-%m-%d").unwrap();
    Basket::new(Currency::VND, RuleBook::vietnam().unwrap().policy_on(day).unwrap(), items)
}
fn rule(n: u128, benefit: Benefit) -> Rule {
    Rule {
        id: key(1_000_000 + n),
        title: format!("R{n}"),
        title_en: None,
        benefit,
        cap: None,
        include: BTreeSet::new(),
        exclude: BTreeSet::new(),
        gifts: BTreeSet::new(),
        min_amount: 0,
        min_quantity: 0,
        priority: i32::try_from(n).unwrap(),
        exclusive: false,
        group: None,
        with_price_lists: false,
        code: None,
        code_id: None,
        budget_left: None,
        legal_cap: Some(5_000),
        cut_cap: Some(5_000),
        enforce: true,
        closed: None,
    }
}
fn bg(buy: i64, get: i64, percent: i32) -> Benefit {
    Benefit::BuyGet { buy, get, percent, max_sets: None }
}
fn run(b: &Basket, r: &[Rule]) -> Vec<(usize, Result<Cut, Reason>)> {
    goods(b, r).unwrap().into_iter().map(|s| (s.rule, s.result)).collect()
}
fn total(b: &Basket, r: &[Rule]) -> i64 {
    run(b, r).iter().filter_map(|s| s.1.as_ref().ok()).map(|c| c.amount).sum()
}
fn why(b: &Basket, r: &[Rule], at: usize) -> String {
    match &run(b, r).into_iter().find(|s| s.0 == at).unwrap().1 {
        Ok(c) => format!("ok {}", c.amount),
        Err(e) => e.as_str().to_owned(),
    }
}

/// Hai quà thường đã lấp đầy hạn mức của hai món khác nhau trong một dòng: quà khai giá vốn không còn món nào để dựa vào.
#[test]
fn at_cost_on_carrying_units() {
    let b = basket(vec![
        item(1, 2, 100_000, 100_000),
        item(2, 1, 50_000, 50_000),
        item(3, 1, 50_000, 50_000),
        item(4, 1, 30_000, 30_000),
    ]);
    let of =
        |n, g: u128| Rule { include: set(&[1]), gifts: set(&[g]), ..rule(n, bg(1, 1, 10_000)) };
    let cost_last = [of(1, 2), of(2, 3), Rule { legal_cap: None, ..of(3, 4) }];
    let cost_first = [of(2, 2), of(3, 3), Rule { legal_cap: None, ..of(1, 4) }];
    eprintln!("last {:?}\n first {:?}", run(&b, &cost_last), run(&b, &cost_first));
    let ordinary: i64 = 100_000; // full room of both units
    assert!(total(&b, &cost_last) <= ordinary, "{} > {}", total(&b, &cost_last), ordinary);
}

/// Miễn phí giao khai giá vốn, trên hàng đã mang đủ quà.
#[test]
fn at_cost_delivery_on_carrying() {
    let b = basket(vec![item(1, 1, 100_000, 100_000), item(2, 1, 50_000, 50_000)]);
    let gift = Rule { include: set(&[1]), gifts: set(&[2]), ..rule(1, bg(1, 1, 10_000)) };
    let ship =
        Rule { include: set(&[1]), legal_cap: None, ..rule(2, Benefit::ShippingPercent(10_000)) };
    let rules = [gift, ship];
    let g = goods(&b, &rules).unwrap();
    let s = shipping(&b, &rules, &g, 30_000).unwrap();
    eprintln!("{g:?}\n{s:?}");
    assert!(s[0].result.is_err(), "at-cost delivery added on goods whose limit is full");
}

/// "Món thứ hai nửa giá": món đang giảm sẵn đúng nửa giá thì bỏ qua, lấy món kế.
#[test]
fn clearance_item_takes_the_place() {
    let second = [rule(1, bg(1, 1, 5_000))];
    let without = basket(vec![item(1, 2, 300_000, 300_000)]);
    let with = basket(vec![item(1, 2, 300_000, 300_000), item(2, 1, 20_000, 40_000)]);
    eprintln!(
        "without {} with {} {}",
        total(&without, &second),
        total(&with, &second),
        why(&with, &second, 0)
    );
    assert!(total(&with, &second) > 0);
}

/// Chương trình đứng một mình không giảm được gì, mà đứng sau khoản khác thì có.
#[test]
fn dropped_before_the_search() {
    let of = |normal| {
        let b = basket(vec![
            item(1, 2, 300_000, 300_000),
            item(2, 1, 20_000, normal),
            item(3, 1, 200_000, 200_000),
        ]);
        let gift = Rule { include: set(&[3]), gifts: set(&[2]), ..rule(1, bg(1, 1, 10_000)) };
        let second = Rule { include: set(&[1, 2]), ..rule(2, bg(1, 1, 5_000)) };
        let r = [gift, second];
        (total(&b, &r), why(&b, &r, 1))
    };
    let (half, nearly) = (of(40_000), of(39_998));
    eprintln!("half {half:?} nearly {nearly:?}");
    assert_eq!(half.0, nearly.0);
}

/// Mã đúng mà thua một chương trình tự áp dụng: lý do là thua, không phải thiếu điều kiện.
#[test]
fn reason_of_a_code_that_lost() {
    // Buy 2 get 1 of A by itself; the code gives G for 3 A.
    let b = basket(vec![item(1, 3, 100_000, 100_000), item(2, 1, 60_000, 60_000)]);
    let auto = Rule { include: set(&[1]), ..rule(1, bg(2, 1, 10_000)) };
    let code = Rule {
        include: set(&[1]),
        gifts: set(&[2]),
        code: Some("REAL".into()),
        ..rule(2, bg(3, 1, 10_000))
    };
    eprintln!("alone {}", why(&b, std::slice::from_ref(&code), 0));
    let r = [auto, code];
    let said = why(&b, &r, 1);
    assert_eq!(said, "not_combined");
}

/// Chế độ cảnh báo: trần của chương trình đã đưa quà về trong hạn mức thì không còn phần vượt.
#[test]
fn over_after_program_cap() {
    let b = basket(vec![item(1, 1, 100_000, 100_000), item(2, 1, 80_000, 80_000)]);
    let gift = Rule {
        include: set(&[1]),
        gifts: set(&[2]),
        cap: Some(40_000),
        enforce: false,
        ..rule(1, bg(1, 1, 10_000))
    };
    let c = run(&b, &[gift])[0].1.clone().unwrap();
    assert_eq!((c.amount, c.over), (40_000, 0), "{c:?}");
}

struct Dice(pub u64);
impl Dice {
    fn to(&mut self, low: i64, high: i64) -> i64 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        let x = (self.0 ^ (self.0 >> 31)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        low + i64::try_from((x >> 20) % u64::try_from(high - low + 1).unwrap()).unwrap()
    }
    fn one_in(&mut self, n: i64) -> bool {
        self.to(1, n) == 1
    }
    fn some(&mut self, lines: u128, n: i64) -> BTreeSet<Uuid> {
        (1..=lines).filter(|_| self.one_in(n)).map(key).collect()
    }
}
fn any(d: &mut Dice, n: u128, lines: u128, warn: bool) -> Rule {
    let p = |x: i64| i32::try_from(x).unwrap();
    let benefit = match d.to(0, 9) {
        0 | 1 => Benefit::Percent(p(d.to(1, 60) * 100)),
        2 => Benefit::Amount(d.to(1, 300) * 777),
        3 => Benefit::AmountEach(d.to(1, 40) * 1_003),
        4..=7 => Benefit::BuyGet {
            buy: d.to(1, 3),
            get: d.to(1, 2),
            percent: if d.one_in(4) { p(d.to(1, 99) * 100) } else { 10_000 },
            max_sets: d.one_in(3).then(|| d.to(1, 2)),
        },
        _ => Benefit::Tiers {
            by: [CountBy::Variant, CountBy::Product, CountBy::All]
                [usize::try_from(d.to(0, 2)).unwrap()],
            steps: vec![
                Tier { from: 2, price: TierPrice::Percent(p(d.to(1, 30) * 100)) },
                Tier { from: 4, price: TierPrice::Each(d.to(1, 200) * 1_000) },
            ],
        },
    };
    let mut r = rule(n, benefit);
    r.priority = p(d.to(0, 3));
    if d.one_in(2) {
        r.include = d.some(lines, 2);
    }
    if d.one_in(6) {
        r.exclude = d.some(lines, 4);
    }
    if matches!(r.benefit, Benefit::BuyGet { .. }) && !d.one_in(3) {
        r.gifts = d.some(lines, 3);
    }
    if d.one_in(6) {
        r.cap = Some(d.to(1, 200) * 1_000);
    }
    if d.one_in(4) {
        r.group = Some(["x", "y"][usize::try_from(d.to(0, 1)).unwrap()].into());
    }
    if d.one_in(4) {
        r.code = Some(format!("C{n}"));
    }
    if d.one_in(8) {
        r.exclusive = true;
    }
    if d.one_in(5) {
        r.budget_left = Some(d.to(1, 150) * 1_000);
    }
    if d.one_in(8) {
        r.min_quantity = d.to(1, 5);
    }
    if r.benefit.is_gift() && d.one_in(3) {
        r.legal_cap = None;
    }
    r.enforce = !warn;
    r
}
fn any_basket(d: &mut Dice) -> Basket {
    let n = u128::try_from(d.to(1, 5)).unwrap();
    let items = (1..=n).map(|i| {
        let q = d.to(1, 5);
        let unit = if d.one_in(12) {
            0
        } else {
            d.to(1, 30) * 10_000 + if d.one_in(2) { d.to(0, 999) } else { 0 }
        };
        let normal = if d.one_in(3) { unit + d.to(0, 20) * 10_000 } else { unit };
        item(i, q, unit, normal)
    });
    let mut b = basket(items.collect());
    b.max_codes = usize::try_from(d.to(0, 3)).unwrap();
    if d.one_in(3) {
        b.order_cap = Some(i32::try_from(d.to(5, 70) * 100).unwrap());
    }
    b
}
fn say(b: &Basket, r: &[Rule]) -> String {
    let ids = |s: &BTreeSet<Uuid>| s.iter().map(|x| x.as_u128()).collect::<Vec<_>>();
    let mut out = format!(
        "items(id,q,amount,normal) {:?} cap {:?} codes {}\n",
        b.items
            .iter()
            .map(|i| (i.variant_id.as_u128(), i.quantity, i.amount, i.normal))
            .collect::<Vec<_>>(),
        b.order_cap,
        b.max_codes
    );
    for one in r {
        out += &format!(
            " R{} p{} {:?} in{:?} ex{:?} gifts{:?} cap{:?} g{:?} x{} code{} budget{:?} minq{} law{:?}/{:?}\n",
            one.id.as_u128() - 1_000_000,
            one.priority,
            one.benefit,
            ids(&one.include),
            ids(&one.exclude),
            ids(&one.gifts),
            one.cap,
            one.group,
            one.exclusive,
            one.code.is_some(),
            one.budget_left,
            one.min_quantity,
            one.legal_cap,
            one.cut_cap
        );
    }
    for (at, res) in run(b, r) {
        match res {
            Ok(c) => {
                out += &format!(
                    " -> R{} {} own{:?} lines{:?} bought{:?} reduced{:?} given{:?} charged{:?} reserved{:?} {:?} over{}\n",
                    at + 1,
                    c.amount,
                    c.own,
                    c.lines,
                    c.bought,
                    c.reduced,
                    c.given,
                    c.charged,
                    c.reserved,
                    c.lowered,
                    c.over
                )
            }
            Err(e) => out += &format!(" -> R{} {}\n", at + 1, e.as_str()),
        }
    }
    out
}

/// Mọi điều suy ra được từ hợp đồng, cho một giỏ ngẫu nhiên.
fn check(b: &Basket, r: &[Rule], warn: bool) -> Vec<String> {
    let mut bad = Vec::new();
    let steps = run(b, r);
    let cuts: Vec<(usize, Cut)> =
        steps.iter().filter_map(|s| Some((s.0, s.1.clone().ok()?))).collect();
    if steps.len() != r.len() {
        bad.push("not every program answered".into());
    }
    let sum: i64 = cuts.iter().map(|c| c.1.amount).sum();
    // allowed set
    let used: Vec<&Rule> = cuts.iter().map(|c| &r[c.0]).collect();
    let ok = |s: &[&Rule]| {
        let groups: Vec<_> = s.iter().filter_map(|x| x.group.clone()).collect();
        s.iter().filter(|x| x.code.is_some()).count() <= b.max_codes
            && (s.len() < 2 || s.iter().all(|x| !x.exclusive))
            && groups.iter().collect::<BTreeSet<_>>().len() == groups.len()
    };
    if !ok(&used) {
        bad.push("forbidden set".into());
    }
    // brute force
    let mut free = b.clone();
    free.max_codes = usize::MAX;
    let mut best = 0;
    for mask in 1..(1_usize << r.len()) {
        let s: Vec<&Rule> =
            r.iter().enumerate().filter(|x| mask & (1 << x.0) != 0).map(|x| x.1).collect();
        if ok(&s) {
            let plain: Vec<Rule> = s
                .into_iter()
                .map(|x| Rule { group: None, code: None, exclusive: false, ..x.clone() })
                .collect();
            best = best.max(total(&free, &plain));
        }
    }
    if best != sum {
        bad.push(format!("best {best} got {sum}"));
    }
    // order
    let mut other: Vec<Rule> = r.to_vec();
    other.reverse();
    let mut turned = basket(b.items.iter().rev().cloned().collect());
    (turned.max_codes, turned.order_cap) = (b.max_codes, b.order_cap);
    let name = |r: &[Rule], s: Vec<(usize, Result<Cut, Reason>)>| {
        s.into_iter().map(|(at, x)| (r[at].id, x)).collect::<Vec<_>>()
    };
    if name(r, steps.clone()) != name(&other, run(&turned, &other)) {
        bad.push("order matters".into());
    }
    // sums
    let whole: i64 = b.items.iter().map(|i| i.amount).sum();
    if b.order_cap.is_some_and(|c| i128::from(sum) * 10_000 > i128::from(whole) * i128::from(c)) {
        bad.push("order cap".into());
    }
    let n = b.items.len();
    let (mut own, mut net, mut given, mut charged, mut reserved) =
        (vec![0; n], vec![0; n], vec![0; n], vec![0; n], vec![0; n]);
    let mut need = vec![0; n];
    for (at, c) in &cuts {
        let x = &r[*at];
        if x.cap.is_some_and(|m| c.amount > m) || x.budget_left.is_some_and(|m| c.amount > m) {
            bad.push("cap or budget".into());
        }
        if c.lines.iter().map(|l| l.1).sum::<i64>() != c.amount
            || c.own.iter().map(|l| l.1).sum::<i64>() != c.amount
            || c.amount <= 0
        {
            bad.push("sum".into());
        }
        for (l, o) in &c.own {
            own[*l] += o;
            if b.items[*l].tags.iter().any(|t| x.exclude.contains(t)) {
                bad.push("excluded goods".into());
            }
        }
        for (l, o) in &c.lines {
            net[*l] += o;
            if *o <= 0 {
                bad.push("zero line".into());
            }
        }
        for (l, u) in &c.given {
            given[*l] += u;
            if b.items[*l].amount == 0 {
                bad.push("gave what is free".into());
            }
        }
        for (l, v) in &c.charged {
            if !x.legal_cap.is_none() {
                charged[*l] += v;
            }
        }
        for (l, u) in &c.reserved {
            reserved[*l] += u;
        }
        for (l, u) in &c.bought {
            need[*l] = need[*l].max(*u);
            if b.items[*l].amount == 0 {
                bad.push("bought what is free".into());
            }
        }
        if let Benefit::BuyGet { buy, get, percent, .. } = x.benefit {
            let count = |v: &[(usize, i64)]| v.iter().map(|y| y.1).sum::<i64>();
            if count(&c.bought) != (count(&c.reduced) + get - 1) / get * buy {
                bad.push(format!("bought {:?} for {:?}", c.bought, c.reduced));
            }
            if percent == 10_000 && c.lowered.is_empty() && !warn && c.given != c.reduced {
                bad.push("not given".into());
            }
        }
    }
    for l in 0..n {
        let i = &b.items[l];
        let paid = i.quantity - given[l];
        if net[l] > i.amount || own[l] > i.amount || paid < 0 {
            bad.push(format!("line {l} below 0"));
        }
        if need[l] > paid {
            bad.push(format!("line {l}: needed {} paid {paid}", need[l]));
        }
        if !warn {
            // Units bought for an at-cost gift carry nothing else: the others alone hold what is charged.
            let rest = paid - reserved[l];
            if rest < 0 {
                bad.push(format!("line {l}: {} at cost of {paid}", reserved[l]));
            }
            if i128::from(charged[l] - 2) * 2 * i128::from(i.quantity)
                > i128::from(i.normal) * i128::from(rest)
            {
                bad.push(format!(
                    "line {l}: gifts {} on {rest} free units of {}",
                    charged[l],
                    i.normal / i.quantity
                ));
            }
            // price of paid units, unless the shop's own price is below already
            let least = i128::from(i.normal) * i128::from(paid);
            if own[l] > 0
                && i128::from(i.amount - own[l] + 2) * 2 * i128::from(i.quantity) < least
                && cuts.iter().any(|c| c.1.given.is_empty() && c.1.own.iter().any(|o| o.0 == l))
                && i.amount * 2 >= i.normal
            {
                bad.push(format!("line {l}: left {} of {least}", i.amount - own[l]));
            }
        }
    }
    bad
}
fn fuzz(seed: u64, rounds: usize, most: i64, warn: bool) {
    let mut d = Dice(seed);
    let mut kinds: std::collections::BTreeMap<String, (usize, String)> =
        std::collections::BTreeMap::new();
    for _ in 0..rounds {
        let b = any_basket(&mut d);
        let lines = u128::try_from(b.items.len()).unwrap();
        let r: Vec<Rule> = (1..=u128::try_from(d.to(1, most)).unwrap())
            .map(|n| any(&mut d, n, lines, warn))
            .collect();
        for one in check(&b, &r, warn) {
            let kind: String = one.chars().filter(|c| !c.is_ascii_digit()).take(24).collect();
            let slot = kinds.entry(kind).or_insert((0, format!("{one}\n{}", say(&b, &r))));
            slot.0 += 1;
            let text = format!("{one}\n{}", say(&b, &r));
            if text.len() < slot.1.len() {
                slot.1 = text;
            }
        }
    }
    let text: Vec<String> =
        kinds.iter().map(|(k, v)| format!("== {k}: {}/{rounds}\n{}", v.0, v.1)).collect();
    assert!(kinds.is_empty(), "{}", text.join("\n"));
}
#[test]
fn fuzz_enforced() {
    fuzz(4_711, 8_000, 6, false);
}
#[test]
fn fuzz_warn() {
    fuzz(4_712, 4_000, 5, true);
}

/// Nhiều quà trên ít hàng, một phần ba khai giá vốn: món đã mang đủ quà thường thì không mang thêm.
#[test]
fn fuzz_gifts_on_gifts() {
    let mut d = Dice(99);
    let (mut bad, mut least) = (0, String::new());
    for _ in 0..40_000 {
        let q = d.to(1, 4);
        let mut items = vec![item(1, q, 100_000, 100_000)];
        for n in 2..=5 {
            let u = d.to(1, 5) * 10_000;
            items.push(item(n, d.to(1, 3), u, u));
        }
        let b = basket(items);
        let count = u128::try_from(d.to(2, 4)).unwrap();
        let r: Vec<Rule> = (1..=count)
            .map(|n| {
                let g = u128::try_from(d.to(2, 5)).unwrap();
                let mut one = Rule {
                    include: set(&[1]),
                    gifts: set(&[g]),
                    ..rule(n, bg(d.to(1, 2), 1, 10_000))
                };
                if d.one_in(3) {
                    one.legal_cap = None;
                }
                one
            })
            .collect();
        for text in check(&b, &r, false) {
            bad += 1;
            let text = format!("{text}\n{}", say(&b, &r));
            if least.is_empty() || text.len() < least.len() {
                least = text;
            }
        }
    }
    assert!(bad == 0, "{bad}\n{least}");
}
