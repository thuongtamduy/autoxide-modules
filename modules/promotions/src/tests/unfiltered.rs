//! Phép tính so với việc thử MỌI bộ được phép mà không qua bước lọc nào của nó; hạn mức và tiền tính lại chỉ từ câu trả lời; và bước phí giao khi có mã đã thua.
use std::collections::BTreeSet;

use autoxide_kernel::currency::Currency;
use modules_money::{RuleBook, TaxTreatment};
use uuid::Uuid;

use crate::engine::{
    Basket, Benefit, CountBy, Cut, Item, Rule, Step, Tier, TierPrice, again, goods, shipping,
};

fn k(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn ks(v: &[u128]) -> BTreeSet<Uuid> {
    v.iter().map(|n| k(*n)).collect()
}
fn it(n: u128, q: i64, unit: i64, normal: i64) -> Item {
    Item {
        variant_id: k(n),
        product_id: k(700 + n),
        quantity: q,
        amount: q * unit,
        normal: q * normal,
        market: None,
        cost: None,
        from_price_list: false,
        tax: TaxTreatment::NotSubject,
        tags: ks(&[n, 700 + n]),
        inside: BTreeSet::new(),
        promotable: true,
    }
}
fn bk(items: Vec<Item>) -> Basket {
    let day = autoxide_kernel::time::Date::parse_from_str("2026-08-20", "%Y-%m-%d").unwrap();
    Basket::new(Currency::VND, RuleBook::vietnam().unwrap().policy_on(day).unwrap(), items)
}
fn ru(n: u128, benefit: Benefit) -> Rule {
    Rule {
        id: k(9_000 + n),
        title: format!("P{n}"),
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
        cost_cap: None,
        enforce: true,
        closed: None,
    }
}
fn bg(buy: i64, get: i64, percent: i32) -> Benefit {
    Benefit::BuyGet { buy, get, percent, max_sets: None }
}
fn cuts(steps: &[Step]) -> Vec<(usize, Cut)> {
    steps.iter().filter_map(|s| Some((s.rule, s.result.clone().ok()?))).collect()
}
fn sum(steps: &[Step]) -> i64 {
    cuts(steps).iter().map(|c| c.1.amount).sum()
}
fn told(b: &Basket, r: &[Rule], s: &[Step]) -> String {
    let ids = |x: &BTreeSet<Uuid>| x.iter().map(Uuid::as_u128).collect::<Vec<_>>();
    let mut t = String::new();
    for i in &b.items {
        t += &format!(
            "  item{} q{} amount{} normal{}\n",
            i.variant_id.as_u128(),
            i.quantity,
            i.amount,
            i.normal
        );
    }
    t += &format!("  cap{:?} codes{}\n", b.order_cap, b.max_codes);
    for x in r {
        t += &format!(
            "  R{} pr{} {:?} in{:?} ex{:?} gifts{:?} cap{:?} min{}/{} grp{:?} code{} ex{} bud{:?} law{:?}/{:?}\n",
            x.id.as_u128() - 9_000,
            x.priority,
            x.benefit,
            ids(&x.include),
            ids(&x.exclude),
            ids(&x.gifts),
            x.cap,
            x.min_amount,
            x.min_quantity,
            x.group,
            x.code.is_some(),
            x.exclusive,
            x.budget_left,
            x.legal_cap,
            x.cut_cap
        );
    }
    for x in s {
        t += &match &x.result {
            Ok(c) => format!(
                "  -> R{} {} own{:?} lines{:?} bought{:?} given{:?} charged{:?} closed{:?} {:?}\n",
                r[x.rule].id.as_u128() - 9_000,
                c.amount,
                c.own,
                c.lines,
                c.bought,
                c.given,
                c.charged,
                c.closed,
                c.lowered
            ),
            Err(e) => format!("  -> R{} {}\n", r[x.rule].id.as_u128() - 9_000, e.as_str()),
        };
    }
    t
}

/// Giá theo số lượng đứng một mình không giảm gì (bậc trên cùng đắt hơn giá bán), mà đứng sau một món quà thì có.
#[test]
fn tiers_only_useful_behind_a_gift() {
    let b = bk(vec![it(1, 5, 80_000, 80_000), it(2, 2, 100_000, 100_000)]);
    let gift = Rule { include: ks(&[2]), gifts: ks(&[1]), ..ru(1, bg(2, 1, 10_000)) };
    let steps = vec![
        Tier { from: 3, price: TierPrice::Percent(1_000) },
        Tier { from: 5, price: TierPrice::Each(90_000) },
    ];
    let tiers = Rule { include: ks(&[1]), ..ru(2, Benefit::Tiers { by: CountBy::Variant, steps }) };
    let r = [gift, tiers];
    let got = goods(&b, &r).unwrap();
    let both = again(&b, &r, |_| true).unwrap();
    assert_eq!(
        sum(&got),
        sum(&both),
        "engine\n{}by hand\n{}",
        told(&b, &r, &got),
        told(&b, &r, &both)
    );
}

/// Miễn phí giao khai giá vốn từ 500.000: bốn trong năm món A đã mang đủ quà.
#[test]
fn at_cost_delivery_with_a_minimum() {
    let b = bk(vec![it(1, 5, 100_000, 100_000), it(2, 4, 50_000, 50_000)]);
    let gift = Rule { include: ks(&[1]), gifts: ks(&[2]), ..ru(1, bg(1, 1, 10_000)) };
    let ship = Rule {
        include: ks(&[1]),
        legal_cap: None,
        min_amount: 500_000,
        ..ru(2, Benefit::ShippingPercent(10_000))
    };
    let r = [gift, ship];
    let g = goods(&b, &r).unwrap();
    let s = shipping(&b, &r, &g, 120_000).unwrap();
    assert!(s[0].result.is_err(), "{}{}", told(&b, &r, &g), told(&b, &r, &s));
}

/// Quà khai giá vốn cho đơn từ 500.000: các món A khác không được mang thêm quà thường.
#[test]
fn at_cost_gift_with_a_minimum() {
    let b =
        bk(vec![it(1, 5, 100_000, 100_000), it(2, 4, 50_000, 50_000), it(3, 1, 400_000, 400_000)]);
    let cost = Rule {
        include: ks(&[1]),
        gifts: ks(&[3]),
        legal_cap: None,
        min_amount: 500_000,
        ..ru(1, bg(1, 1, 10_000))
    };
    let gift = Rule { include: ks(&[1]), gifts: ks(&[2]), ..ru(2, bg(1, 1, 10_000)) };
    let r = [cost, gift];
    let g = goods(&b, &r).unwrap();
    assert!(cuts(&g).len() == 1, "{}", told(&b, &r, &g));
}

/// Hàng đã về 0 đồng không phải hàng mua: không làm ra miễn phí giao.
#[test]
fn delivery_on_goods_that_cost_nothing() {
    let b = bk(vec![it(1, 1, 200_000, 200_000)]);
    let all =
        Rule { legal_cap: Some(10_000), cut_cap: Some(10_000), ..ru(1, Benefit::Percent(10_000)) };
    let r = [all, ru(2, Benefit::ShippingPercent(10_000))];
    let g = goods(&b, &r).unwrap();
    let s = shipping(&b, &r, &g, 30_000).unwrap();
    assert!(s[0].result.is_err(), "{}{}", told(&b, &r, &g), told(&b, &r, &s));
}
#[test]
fn delivery_at_cost_on_a_free_sample() {
    let b = bk(vec![it(1, 1, 100_000, 100_000), it(2, 1, 50_000, 50_000), it(3, 1, 0, 0)]);
    let gift = Rule { include: ks(&[1]), gifts: ks(&[2]), ..ru(1, bg(1, 1, 10_000)) };
    let ship =
        Rule { include: ks(&[1, 3]), legal_cap: None, ..ru(2, Benefit::ShippingPercent(10_000)) };
    let r = [gift, ship];
    let g = goods(&b, &r).unwrap();
    let s = shipping(&b, &r, &g, 30_000).unwrap();
    assert!(s[0].result.is_err(), "{}{}", told(&b, &r, &g), told(&b, &r, &s));
}

struct Rng(u64);
impl Rng {
    fn n(&mut self, lo: i64, hi: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        lo + i64::try_from(self.0 % u64::try_from(hi - lo + 1).unwrap()).unwrap()
    }
    fn p(&mut self, one_in: i64) -> bool {
        self.n(1, one_in) == 1
    }
    fn pick(&mut self, lines: i64, one_in: i64) -> BTreeSet<Uuid> {
        (1..=lines).filter(|_| self.p(one_in)).map(|n| k(u128::try_from(n).unwrap())).collect()
    }
}

fn basket_of(g: &mut Rng) -> (Basket, i64) {
    let n = g.n(1, 5);
    let items = (1..=n).map(|i| {
        let unit = match g.n(0, 9) {
            0 => 0,
            1..=5 => g.n(1, 12) * 25_000,
            _ => g.n(1, 300_000),
        };
        let normal = match g.n(0, 5) {
            0 => unit * 2,
            1 => unit + g.n(0, 100_000),
            _ => unit,
        };
        it(u128::try_from(i).unwrap(), g.n(1, 6), unit, normal)
    });
    let mut b = bk(items.collect());
    b.max_codes = usize::try_from(g.n(0, 3)).unwrap();
    if g.p(4) {
        b.order_cap = Some(i32::try_from(g.n(5, 60) * 100).unwrap());
    }
    (b, n)
}

fn rule_of(g: &mut Rng, n: u128, lines: i64) -> Rule {
    let c = |x: i64| i32::try_from(x).unwrap();
    let benefit = match g.n(0, 11) {
        0 | 1 => Benefit::Percent(c(g.n(1, 10_000))),
        2 => Benefit::Amount(g.n(1, 400_000)),
        3 => Benefit::AmountEach(g.n(1, 90_000)),
        4..=7 => Benefit::BuyGet {
            buy: g.n(1, 4),
            get: g.n(1, 3),
            percent: 10_000,
            max_sets: g.p(3).then_some(1),
        },
        8 | 9 => Benefit::BuyGet {
            buy: g.n(1, 3),
            get: g.n(1, 2),
            percent: c(g.n(100, 9_999)),
            max_sets: None,
        },
        _ => {
            let mut from = 0;
            let steps = (0..g.n(1, 3)).map(|_| {
                from += g.n(1, 3);
                let price = if g.p(2) {
                    TierPrice::Percent(c(g.n(1, 7_000)))
                } else {
                    TierPrice::Each(g.n(0, 200_000))
                };
                Tier { from, price }
            });
            let steps = steps.collect();
            Benefit::Tiers {
                by: [CountBy::Variant, CountBy::Product, CountBy::All]
                    [usize::try_from(g.n(0, 2)).unwrap()],
                steps,
            }
        }
    };
    let mut r = ru(n, benefit);
    r.priority = c(g.n(0, 2));
    if g.p(2) {
        r.include = g.pick(lines, 2);
    }
    if g.p(8) {
        r.exclude = g.pick(lines, 4);
    }
    if matches!(r.benefit, Benefit::BuyGet { .. }) && !g.p(3) {
        r.gifts = g.pick(lines, 2);
    }
    if g.p(6) {
        r.cap = Some(g.n(1, 200_000));
    }
    if g.p(4) {
        r.group = Some(if g.p(2) { "x" } else { "y" }.into());
    }
    if g.p(4) {
        r.code = Some(format!("C{n}"));
    }
    if g.p(10) {
        r.exclusive = true;
    }
    if g.p(5) {
        r.budget_left = Some(g.n(1, 200_000));
    }
    if g.p(8) {
        r.min_quantity = g.n(1, 6);
    }
    r
}

fn allowed(b: &Basket, r: &[Rule], set: &[usize]) -> bool {
    let codes = set.iter().filter(|x| r[**x].code.is_some()).count();
    let mut seen = BTreeSet::new();
    codes <= b.max_codes
        && set.iter().filter_map(|x| r[*x].group.as_ref()).all(|g| seen.insert(g.clone()))
        && (set.len() < 2 || set.iter().all(|x| !r[*x].exclusive))
}

/// Best over every allowed set, applied in the declared order, with no filter of the engine in between.
fn best(b: &Basket, r: &[Rule]) -> (i64, Vec<usize>) {
    let mut order: Vec<usize> = (0..r.len()).filter(|x| !r[*x].benefit.is_on_shipping()).collect();
    let on_lines = |x: &Rule| {
        !x.include.is_empty()
            || matches!(
                x.benefit,
                Benefit::AmountEach(_) | Benefit::BuyGet { .. } | Benefit::Tiers { .. }
            )
    };
    order.sort_by_key(|x| (!on_lines(&r[*x]), r[*x].priority, r[*x].id));
    let mut found = (0, Vec::new());
    for mask in 1..(1_u32 << order.len()) {
        let set: Vec<usize> =
            order.iter().enumerate().filter(|x| mask & (1 << x.0) != 0).map(|x| *x.1).collect();
        if allowed(b, r, &set) {
            let total = sum(&again(b, r, |x| set.iter().any(|at| r[*at].id == x.id)).unwrap());
            if total > found.0 {
                found = (total, set);
            }
        }
    }
    found
}

/// Law and money, re-derived from the answer only: `free` = no limits of law declared at cost.
fn wrong(b: &Basket, r: &[Rule], g: &[Step], fee: Option<(&[Step], i64)>) -> Vec<String> {
    let mut bad = Vec::new();
    let n = b.items.len();
    let mut own = vec![0_i128; n];
    let mut booked = vec![0_i128; n];
    let mut given = vec![0_i128; n];
    let mut load = vec![0_i128; n];
    let mut held = vec![false; n];
    let mut cut_here = vec![false; n];
    let mut market_all = 0_i128;
    for (at, c) in cuts(g) {
        let x = &r[at];
        for (l, v) in &c.own {
            own[*l] += i128::from(*v);
            if c.given.is_empty() {
                cut_here[*l] = true;
            }
        }
        for (l, v) in &c.lines {
            booked[*l] += i128::from(*v);
        }
        for (l, u) in &c.given {
            given[*l] += i128::from(*u);
        }
        for l in &c.closed {
            if held[*l] {
                bad.push("two gifts at cost".into());
            }
            held[*l] = true;
        }
        let market: i128 = c
            .given
            .iter()
            .map(|(l, u)| {
                (2 * i128::from(b.items[*l].amount) * i128::from(*u)
                    + i128::from(b.items[*l].quantity))
                    / (2 * i128::from(b.items[*l].quantity))
            })
            .sum();
        let charged: i128 = c.charged.iter().map(|x| i128::from(x.1)).sum();
        for (l, v) in &c.charged {
            load[*l] += i128::from(*v);
            if !c.bought.iter().any(|x| x.0 == *l) {
                bad.push("charged to goods that were not bought".into());
            }
        }
        if x.legal_cap.is_some() && x.benefit.is_gift() {
            market_all += if c.given.is_empty() { i128::from(c.amount) } else { market };
            if !c.given.is_empty() && charged != market {
                bad.push(format!("gift worth {market} counted as {charged}"));
            }
            if c.given.is_empty() && charged != i128::from(c.amount) {
                bad.push("part of a gift not counted".into());
            }
        }
        // nobody is bought and given at once within one program
        for (l, u) in &c.given {
            let bought = c.bought.iter().find(|x| x.0 == *l).map_or(0, |x| x.1);
            if bought + u > b.items[*l].quantity {
                bad.push("one unit bought and given".into());
            }
        }
        // money of a set stays in the set
        if !c.reduced.is_empty()
            && c.lines.iter().any(|(l, _)| !c.bought.iter().chain(&c.reduced).any(|x| x.0 == *l))
        {
            bad.push("money outside of the set".into());
        }
    }
    let mut paid_value = 0_i128;
    for l in 0..n {
        let i = &b.items[l];
        let (q, amount, normal) =
            (i128::from(i.quantity), i128::from(i.amount), i128::from(i.normal));
        let paid = q - given[l];
        if paid < 0 || own[l] > amount || booked[l] > amount {
            bad.push(format!("line {l}: units or money below 0"));
        }
        if !held[l] {
            paid_value += normal * paid / q;
        }
        // left >= half of the normal price of what is paid
        if cut_here[l] && amount * 2 >= normal && (amount - own[l]) * 2 * q < normal * paid - 2 * q
        {
            bad.push(format!(
                "line {l}: price cut above the limit: left {} for {paid}",
                amount - own[l]
            ));
        }
        if (load[l] - 1) * 2 * q > normal * paid || (held[l] && load[l] > 0) {
            bad.push(format!("line {l}: gifts {} on {} of {normal}/{q}", load[l], paid));
        }
    }
    let mut gifts = market_all;
    if let Some((s, fee)) = fee {
        for (at, c) in cuts(s) {
            if c.amount > fee {
                bad.push("more than the fee".into());
            }
            if r[at].legal_cap.is_some() {
                gifts += i128::from(c.amount);
            }
        }
        if cuts(s).len() > 1 {
            bad.push("two on the fee".into());
        }
    }
    if (gifts - i128::try_from(n).unwrap()) * 2 > paid_value {
        bad.push(format!("gifts {gifts} in all on goods worth {paid_value}"));
    }
    bad
}

#[test]
fn fuzz() {
    let mut g = Rng(0x1234_5678_9abc_def1);
    let mut kinds: std::collections::BTreeMap<String, (usize, String)> =
        std::collections::BTreeMap::new();
    let rounds = 6_000;
    for _ in 0..rounds {
        let (b, lines) = basket_of(&mut g);
        let count = u128::try_from(g.n(1, 6)).unwrap();
        let mut r: Vec<Rule> = (1..=count).map(|n| rule_of(&mut g, n, lines)).collect();
        for x in &mut r {
            if x.benefit.is_gift() && g.p(4) {
                x.legal_cap = None;
            }
        }
        for n in 0..u128::try_from(g.n(0, 2)).unwrap() {
            let mut s = ru(
                20 + n,
                if g.p(2) {
                    Benefit::ShippingPercent(10_000)
                } else {
                    Benefit::ShippingAmount(g.n(1, 100_000))
                },
            );
            if g.p(2) {
                s.include = g.pick(lines, 2);
            }
            r.push(s);
        }
        let fee = g.n(1, 200_000);
        let got = goods(&b, &r).unwrap();
        let s = shipping(&b, &r, &got, fee).unwrap();
        let mut bad = wrong(&b, &r, &got, Some((&s, fee)));
        let (most, set) = best(&b, &r);
        if most != sum(&got) {
            let kind = if r.iter().any(|x| matches!(x.benefit, Benefit::Tiers { .. })) {
                "tiers"
            } else {
                "NOT with other kinds"
            };
            bad.push(format!("best {kind}: {most} by {set:?}, engine {}", sum(&got)));
        }
        for one in bad {
            let kind: String = one.chars().filter(|c| !c.is_ascii_digit()).take(28).collect();
            let text = format!(
                "{one}\n{}{}",
                told(&b, &r, &got),
                told(&b, &r, &s)
                    .lines()
                    .filter(|l| l.contains("->"))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            let slot = kinds.entry(kind).or_insert((0, text.clone()));
            slot.0 += 1;
            if text.len() < slot.1.len() {
                slot.1 = text;
            }
        }
    }
    let text: Vec<String> =
        kinds.iter().map(|(x, v)| format!("== {x}: {}/{rounds}\n{}", v.0, v.1)).collect();
    assert!(text.is_empty(), "{}", text.join("\n"));
}

/// What `plug.rs` does at the fee: the codes refused on the goods are left out, the goods are counted again, and only the programs already on the order are kept.
fn at_the_fee(b: &Basket, r: &[Rule], first: &[Step], fee: i64) -> (i64, i64) {
    let taken: BTreeSet<Uuid> = cuts(first).iter().map(|c| r[c.0].id).collect();
    let less: Vec<Rule> = r
        .iter()
        .filter(|x| x.code.is_none() || x.benefit.is_on_shipping() || taken.contains(&x.id))
        .cloned()
        .collect();
    let kept = again(b, &less, |x| taken.contains(&x.id)).unwrap();
    (sum(&shipping(b, &less, &kept, fee).unwrap()), sum(&shipping(b, r, first, fee).unwrap()))
}

/// Preview with a lost code: the fee step must look at the discounts the order really has.
#[test]
fn fee_step_after_a_lost_code() {
    let mut g = Rng(0xfeed_beef_1234_5677);
    let (mut seen, mut least, mut rounds) = (0, String::new(), 0);
    while rounds < 6_000 {
        let units = [50_000, 100_000, 100_000, 200_000, 200_000];
        let n = g.n(2, 4);
        let items = (1..=n).map(|i| {
            let unit = units[usize::try_from(g.n(0, 4)).unwrap()];
            it(u128::try_from(i).unwrap(), g.n(1, 3), unit, unit)
        });
        let mut b = bk(items.collect());
        b.max_codes = 1;
        if g.p(3) {
            b.order_cap = Some([1_000, 2_000, 3_000][usize::try_from(g.n(0, 2)).unwrap()]);
        }
        let count = u128::try_from(g.n(3, 5)).unwrap();
        let mut r: Vec<Rule> = (1..=count)
            .map(|x| {
                let benefit = match g.n(0, 4) {
                    0 => {
                        Benefit::Percent([1_000, 2_000, 3_000][usize::try_from(g.n(0, 2)).unwrap()])
                    }
                    1 => Benefit::Amount(
                        [20_000, 50_000, 100_000][usize::try_from(g.n(0, 2)).unwrap()],
                    ),
                    _ => bg(g.n(1, 2), 1, 10_000),
                };
                let mut one = ru(x, benefit);
                if matches!(one.benefit, Benefit::BuyGet { .. }) {
                    one.include = ks(&[1]);
                    one.gifts = ks(&[u128::try_from(g.n(2, n)).unwrap()]);
                }
                if g.p(3) {
                    one.group = Some("x".into());
                }
                if g.p(3) {
                    one.code = Some(format!("C{x}"));
                }
                one
            })
            .collect();
        r.push(ru(20, Benefit::ShippingPercent(10_000)));
        rounds += 1;
        let first = goods(&b, &r).unwrap();
        let (asked, right) = at_the_fee(&b, &r, &first, 60_000);
        if asked != right {
            seen += 1;
            let t = format!(
                "fee {asked}, with the goods as they are {right}\n{}",
                told(&b, &r, &first)
            );
            if least.is_empty() || t.len() < least.len() {
                least = t;
            }
        }
    }
    assert!(seen == 0, "{seen} of {rounds}\n{least}");
}

/// More seeds of the search, without the known case of the quantity prices.
#[test]
fn fuzz_no_tiers() {
    let mut g = Rng(0x0dd_ba11_5eed_0001);
    let mut bad = Vec::new();
    for _ in 0..6_000 {
        let (b, lines) = basket_of(&mut g);
        let count = u128::try_from(g.n(2, 6)).unwrap();
        let r: Vec<Rule> = (1..=count)
            .map(|n| {
                loop {
                    let x = rule_of(&mut g, n, lines);
                    if !matches!(x.benefit, Benefit::Tiers { .. }) {
                        break x;
                    }
                }
            })
            .collect();
        let got = goods(&b, &r).unwrap();
        let (most, set) = best(&b, &r);
        if most != sum(&got) {
            bad.push(format!(
                "best {most} by {set:?}, engine {}\n{}",
                sum(&got),
                told(&b, &r, &got)
            ));
        }
        // one more program never gives less
        let fewer = sum(&goods(&b, &r[1..]).unwrap());
        if fewer > sum(&got) {
            bad.push(format!("less with one more: {fewer}\n{}", told(&b, &r, &got)));
        }
        bad.extend(
            wrong(&b, &r, &got, None).into_iter().map(|x| format!("{x}\n{}", told(&b, &r, &got))),
        );
    }
    bad.sort_by_key(String::len);
    assert!(bad.is_empty(), "{}\n{}", bad.len(), bad[0]);
}

/// Time and the same answer twice when there are many programs and lines.
#[test]
fn many() {
    let mut g = Rng(0xabc_def0_1234_5671);
    let mut worst = (0, String::new());
    for (lines, count) in [(100, 10), (100, 30), (100, 200), (3, 13), (1, 200), (100, 12), (30, 60)]
    {
        for kind in 0..4 {
            let items = (1..=lines).map(|i| it(i, g.n(1, 5), g.n(10, 900) * 1_000, 900_000));
            let mut b = bk(items.collect());
            b.max_codes = 1;
            let r: Vec<Rule> = (1..=count)
                .map(|n| {
                    let mut x = ru(
                        n,
                        match kind {
                            0 => bg(1, 1, 10_000),
                            1 => bg(2, 1, 5_000),
                            2 => Benefit::Percent(500),
                            _ => bg(1, 2, 10_000),
                        },
                    );
                    x.legal_cap = Some(10_000);
                    x.cut_cap = Some(10_000);
                    if kind == 3 {
                        x.group = Some(format!("g{}", n % 5));
                        x.gifts = (1..=lines).filter(|i| i % 3 == n % 3).map(k).collect();
                    }
                    x
                })
                .collect();
            let from = std::time::Instant::now();
            let one = goods(&b, &r).unwrap();
            let took = from.elapsed().as_millis();
            let mut turned = b.items.clone();
            turned.reverse();
            let mut other = bk(turned);
            other.max_codes = 1;
            assert_eq!(one, goods(&other, &r).unwrap());
            if took > worst.0 {
                worst = (took, format!("{lines} {count} {kind}"));
            }
        }
    }
}

/// Programs with different limits in one basket: whatever the order, a step never goes above ITS limit, counting everything before it.
#[test]
fn mixed_limits_step_by_step() {
    let mut g = Rng(0x5151_7272_9393_0007);
    let mut bad = Vec::new();
    for _ in 0..6_000 {
        let (b, lines) = basket_of(&mut g);
        let count = u128::try_from(g.n(2, 5)).unwrap();
        let mut r: Vec<Rule> = (1..=count).map(|n| rule_of(&mut g, n, lines)).collect();
        r.push(ru(20, Benefit::ShippingPercent(10_000)));
        for x in &mut r {
            match g.n(0, 3) {
                0 => {
                    x.legal_cap = Some(10_000);
                    x.cut_cap = Some(10_000);
                }
                1 => {
                    if x.benefit.is_gift() {
                        x.cut_cap = None;
                    } else {
                        x.legal_cap = None;
                        x.cut_cap = None;
                    }
                }
                _ => {}
            }
        }
        let steps = goods(&b, &r).unwrap();
        let fee = shipping(&b, &r, &steps, 150_000).unwrap();
        let n = b.items.len();
        let (mut own, mut given, mut load) = (vec![0_i128; n], vec![0_i128; n], vec![0_i128; n]);
        for (at, c) in cuts(&steps) {
            let x = &r[at];
            let i = |l: usize| {
                (
                    i128::from(b.items[l].normal),
                    i128::from(b.items[l].quantity),
                    i128::from(b.items[l].amount),
                )
            };
            for (l, v) in &c.own {
                own[*l] += i128::from(*v);
            }
            for (l, u) in &c.given {
                given[*l] += i128::from(*u);
            }
            for (l, v) in &c.charged {
                load[*l] += i128::from(*v);
            }
            if c.given.is_empty()
                && let Some(cap) = x.cut_cap
            {
                for (l, _) in &c.own {
                    let (normal, q, amount) = i(*l);
                    if (amount - own[*l] + 1) * 10_000 * q
                        < normal * (q - given[*l]) * (10_000 - i128::from(cap))
                    {
                        bad.push(format!(
                            "R{} cuts line {l} above {cap}\n{}",
                            x.id.as_u128() - 9_000,
                            told(&b, &r, &steps)
                        ));
                    }
                }
            }
            if let (true, Some(cap)) = (x.benefit.is_gift(), x.legal_cap) {
                for (l, _) in &c.charged {
                    let (normal, q, _) = i(*l);
                    if (load[*l] - 1) * 10_000 * q > normal * (q - given[*l]) * i128::from(cap) {
                        bad.push(format!(
                            "R{} loads line {l} above {cap}\n{}",
                            x.id.as_u128() - 9_000,
                            told(&b, &r, &steps)
                        ));
                    }
                }
            }
        }
        for (at, c) in cuts(&fee) {
            let cap = i128::from(r[at].legal_cap.unwrap());
            let whole: i128 = (0..n)
                .map(|l| {
                    i128::from(b.items[l].normal)
                        * (i128::from(b.items[l].quantity) - given[l])
                        * cap
                        / i128::from(b.items[l].quantity)
                })
                .sum();
            if (i128::from(c.amount) + load.iter().sum::<i128>() - 1) * 10_000 > whole {
                bad.push(format!("fee {} above\n{}", c.amount, told(&b, &r, &steps)));
            }
        }
    }
    bad.sort_by_key(String::len);
    assert!(bad.is_empty(), "{}\n{}", bad.len(), bad[0]);
}

/// Little work allowed (a price page): still an allowed set, lawful, the same whatever the order of the goods, never above the best.
#[test]
fn little_work() {
    let mut g = Rng(0x9999_1111_2222_0003);
    for _ in 0..4_000 {
        let (mut b, lines) = basket_of(&mut g);
        let count = u128::try_from(g.n(2, 6)).unwrap();
        let r: Vec<Rule> = (1..=count).map(|n| rule_of(&mut g, n, lines)).collect();
        let full = sum(&goods(&b, &r).unwrap());
        b.work = usize::try_from(g.n(1, 400)).unwrap();
        let got = goods(&b, &r).unwrap();
        let mut other = bk(b.items.iter().rev().cloned().collect());
        (other.work, other.order_cap, other.max_codes) = (b.work, b.order_cap, b.max_codes);
        assert_eq!(got, goods(&other, &r).unwrap());
        let set: Vec<usize> = cuts(&got).iter().map(|x| x.0).collect();
        assert!(allowed(&b, &r, &set) && sum(&got) <= full, "{}", told(&b, &r, &got));
        assert_eq!(wrong(&b, &r, &got, None), Vec::<String>::new());
    }
}
