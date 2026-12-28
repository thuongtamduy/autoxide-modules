//! Nhiều chương trình xếp chồng: bộ được chọn là bộ lợi nhất, thêm một chương trình không làm ai được giảm ít hơn, hạn mức vẫn giữ khi các chương trình khai khác nhau. Không dùng gì của các
//! file test khác, để một chỗ viết sai không che cho chỗ kia.
use std::collections::BTreeSet;

use autoxide_kernel::currency::Currency;
use modules_money::{RuleBook, TaxTreatment};
use uuid::Uuid;

use crate::engine::{Basket, Benefit, CountBy, Cut, Item, Rule, Tier, TierPrice, goods};

fn key(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn set(ids: &[u128]) -> BTreeSet<Uuid> {
    ids.iter().map(|n| key(*n)).collect()
}
fn item(n: u128, quantity: i64, unit: i64) -> Item {
    Item {
        variant_id: key(n),
        product_id: key(1_000 + n),
        quantity,
        amount: unit * quantity,
        normal: unit * quantity,
        market: None,
        cost: None,
        from_price_list: false,
        tax: TaxTreatment::NotSubject,
        tags: set(&[n, 1_000 + n]),
        inside: BTreeSet::new(),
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
        priority: 100,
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
fn give(buy: i64, get: i64) -> Benefit {
    Benefit::BuyGet { buy, get, percent: 10_000, max_sets: None }
}
/// (program number, cut) in the order applied.
fn cuts(basket: &Basket, rules: &[Rule]) -> Vec<(u128, Cut)> {
    let steps = goods(basket, rules).unwrap();
    let id = |at: usize| rules[at].id.as_u128() - 1_000_000;
    steps.into_iter().filter_map(|s| Some((id(s.rule), s.result.ok()?))).collect()
}
fn total(basket: &Basket, rules: &[Rule]) -> i64 {
    cuts(basket, rules).iter().map(|one| one.1.amount).sum()
}

struct Dice(pub u64);
impl Dice {
    fn to(&mut self, low: i64, high: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        low + i64::try_from(self.0 % u64::try_from(high - low + 1).unwrap()).unwrap()
    }
    fn one_in(&mut self, n: i64) -> bool {
        self.to(1, n) == 1
    }
    fn some(&mut self, lines: u128, share: i64) -> BTreeSet<Uuid> {
        (1..=lines).filter(|_| self.one_in(share)).map(key).collect()
    }
}

fn any_rule(d: &mut Dice, n: u128, lines: u128) -> Rule {
    let benefit = match d.to(0, 6) {
        0 | 1 => Benefit::Percent(i32::try_from(d.to(1, 50) * 100).unwrap()),
        2 => Benefit::Amount(d.to(1, 300) * 1_000),
        3 => Benefit::AmountEach(d.to(1, 40) * 1_000),
        4 => {
            let get = d.to(1, 2);
            Benefit::BuyGet {
                buy: d.to(2 * get, 4),
                get,
                percent: 10_000,
                max_sets: d.one_in(3).then_some(1),
            }
        }
        5 => Benefit::BuyGet {
            buy: d.to(1, 3),
            get: 1,
            percent: i32::try_from(d.to(10, 50) * 100).unwrap(),
            max_sets: None,
        },
        _ => Benefit::Tiers {
            by: [CountBy::Variant, CountBy::Product, CountBy::All]
                [usize::try_from(d.to(0, 2)).unwrap()],
            steps: vec![
                Tier {
                    from: 2,
                    price: TierPrice::Percent(i32::try_from(d.to(1, 20) * 100).unwrap()),
                },
                Tier {
                    from: 4,
                    price: TierPrice::Percent(i32::try_from(d.to(20, 40) * 100).unwrap()),
                },
            ],
        },
    };
    let mut one = rule(n, benefit);
    one.priority = i32::try_from(d.to(0, 3)).unwrap();
    if d.one_in(2) {
        one.include = d.some(lines, 2);
    }
    if matches!(one.benefit, Benefit::BuyGet { .. }) && d.one_in(2) {
        one.gifts = d.some(lines, 4);
    }
    if d.one_in(4) {
        one.cap = Some(d.to(10, 200) * 1_000);
    }
    if d.one_in(3) {
        one.group = Some(["x", "y"][usize::try_from(d.to(0, 1)).unwrap()].to_owned());
    }
    one
}

fn say(b: &Basket, rules: &[Rule]) -> String {
    let items: Vec<_> =
        b.items.iter().map(|i| (i.variant_id.as_u128(), i.quantity, i.amount, i.normal)).collect();
    let mut out =
        format!("basket {items:?} order_cap {:?} max_codes {}\n", b.order_cap, b.max_codes);
    for r in rules {
        let ids = |s: &BTreeSet<Uuid>| s.iter().map(|x| x.as_u128()).collect::<Vec<_>>();
        out += &format!(
            "  R{} p{} {:?} in{:?} gifts{:?} cap{:?} group{:?} excl{} law{:?}/{:?} budget{:?}\n",
            r.id.as_u128() - 1_000_000,
            r.priority,
            r.benefit,
            ids(&r.include),
            ids(&r.gifts),
            r.cap,
            r.group,
            r.exclusive,
            r.legal_cap,
            r.cut_cap,
            r.budget_left
        );
    }
    for (n, c) in cuts(b, rules) {
        out += &format!(
            "  -> R{n} {} own{:?} lines{:?} bought{:?} reduced{:?} given{:?} charged{:?} {:?}\n",
            c.amount, c.own, c.lines, c.bought, c.reduced, c.given, c.charged, c.lowered
        );
    }
    out
}

fn monotone(
    seed: u64,
    rounds: usize,
    lines: (i64, i64),
    count: (i64, i64),
) -> (usize, i64, String) {
    let mut d = Dice(seed);
    let (mut bad, mut worst, mut shown) = (0, 0, String::new());
    for _ in 0..rounds {
        let n = u128::try_from(d.to(lines.0, lines.1)).unwrap();
        let b = basket(
            (1..=n)
                .map(|i| {
                    let q = d.to(1, 3);
                    item(i, q, d.to(10, 300) * 1_000)
                })
                .collect(),
        );
        let c = u128::try_from(d.to(count.0, count.1)).unwrap();
        let rules: Vec<Rule> = (1..=c).map(|i| any_rule(&mut d, i, n)).collect();
        let whole = total(&b, &rules);
        let mut gap = 0;
        for out in 0..rules.len() {
            let mut fewer = rules.clone();
            fewer.remove(out);
            gap = gap.max(total(&b, &fewer) - whole);
        }
        if gap > 0 {
            bad += 1;
            if gap > worst {
                worst = gap;
                shown = format!("gap {gap} of {whole}, {n} lines {c} programs");
            }
        }
    }
    (bad, worst, shown)
}

#[test]
fn monotone_small() {
    let found = monotone(77, 3_000, (1, 8), (2, 6));
    assert_eq!(found.0, 0, "{found:?}");
}
#[test]
fn monotone_8_programs_100_lines() {
    let found = monotone(78, 20, (100, 100), (8, 8));
    assert_eq!(found.0, 0, "{found:?}");
}
#[test]
fn monotone_10_programs_20_lines() {
    let found = monotone(79, 40, (20, 30), (10, 10));
    assert_eq!(found.0, 0, "{found:?}");
}
#[test]
fn monotone_12_programs_10_lines() {
    let found = monotone(80, 60, (5, 10), (12, 12));
    assert_eq!(found.0, 0, "{found:?}");
}

/// Thứ tự trong giỏ và thứ tự chương trình trong database không đổi gì.
#[test]
fn order_changes_nothing() {
    let mut d = Dice(5);
    for _ in 0..8_000 {
        let n = u128::try_from(d.to(1, 6)).unwrap();
        let items: Vec<Item> = (1..=n)
            .map(|i| {
                let q = d.to(1, 5);
                item(i, q, d.to(1, 6) * 50_000)
            })
            .collect();
        let c = u128::try_from(d.to(1, 6)).unwrap();
        let rules: Vec<Rule> = (1..=c).map(|i| any_rule(&mut d, i, n)).collect();
        let one = basket(items.clone());
        let (mut items, mut other) = (items, rules.clone());
        for at in (1..items.len()).rev() {
            items.swap(at, usize::try_from(d.to(0, i64::try_from(at).unwrap())).unwrap());
        }
        for at in (1..other.len()).rev() {
            other.swap(at, usize::try_from(d.to(0, i64::try_from(at).unwrap())).unwrap());
        }
        let two = basket(items);
        assert_eq!(cuts(&one, &rules), cuts(&two, &other), "{}", say(&one, &rules));
    }
}

/// Dòng không chương trình nào đụng tới thì không đổi gì.
#[test]
fn other_goods_change_nothing() {
    let mut d = Dice(6);
    for _ in 0..8_000 {
        let n = u128::try_from(d.to(1, 5)).unwrap();
        let mut items: Vec<Item> = (1..=n)
            .map(|i| {
                let q = d.to(1, 5);
                item(i, q, d.to(10, 300) * 1_000)
            })
            .collect();
        let c = u128::try_from(d.to(1, 5)).unwrap();
        let rules: Vec<Rule> =
            (1..=c).map(|i| Rule { exclude: set(&[900]), ..any_rule(&mut d, i, n) }).collect();
        let one = basket(items.clone());
        items.push(item(900, 3, 77_000));
        let two = basket(items);
        assert_eq!(cuts(&one, &rules), cuts(&two, &rules));
    }
}

/// Hạn mức tính lại từng dòng, từng lần tặng: các chương trình khai khác nhau, hàng đang có giá tạm thời.
#[test]
fn law_mixed() {
    let mut d = Dice(8);
    let mut bad = Vec::new();
    for _ in 0..40_000 {
        let n = u128::try_from(d.to(1, 4)).unwrap();
        let items = (1..=n).map(|i| {
            let q = d.to(1, 6);
            let mut one = item(i, q, d.to(10_000, 300_000));
            if d.one_in(3) {
                one.normal = one.amount + q * d.to(0, 300_000);
            }
            one
        });
        let b = basket(items.collect());
        let c = u128::try_from(d.to(1, 5)).unwrap();
        let rules: Vec<Rule> = (1..=c)
            .map(|i| {
                let mut one = any_rule(&mut d, i, n);
                if let Benefit::BuyGet { buy, get, percent: 10_000, .. } = &mut one.benefit {
                    (*buy, *get) = (d.to(1, 3), d.to(1, 2));
                }
                (one.legal_cap, one.cut_cap) = match (d.to(0, 6), one.benefit.is_gift()) {
                    (0, _) => (Some(10_000), Some(10_000)),
                    (1, true) => (None, Some(5_000)),
                    (1, false) => (None, None),
                    (2, true) => (Some(5_000), None),
                    _ => (Some(5_000), Some(5_000)),
                };
                one
            })
            .collect();
        let all = cuts(&b, &rules);
        let of = |n: u128| &rules[usize::try_from(n - 1).unwrap()];
        let lines = b.items.len();
        let mut price: Vec<i64> = b.items.iter().map(|i| i.amount).collect();
        let mut given = vec![0_i64; lines];
        for (n, cut) in &all {
            let r = of(*n);
            let was = price.clone();
            for (at, off) in &cut.own {
                price[*at] -= off;
                assert!(price[*at] >= 0);
            }
            for (at, units) in &cut.given {
                given[*at] += units;
            }
            let gift = !cut.given.is_empty();
            for (at, off) in &cut.own {
                let i = &b.items[*at];
                let paid = i.quantity - given[*at];
                let Some(cap) = (if gift {
                    None
                } else if r.benefit.is_gift() {
                    r.cut_cap
                } else {
                    r.legal_cap
                }) else {
                    continue;
                };
                // After a price cut under a limit the paid units keep at least (1 - cap) of their normal price.
                let least = i128::from(i.normal) * i128::from(paid) * i128::from(10_000 - cap);
                if i128::from(price[*at]) * i128::from(i.quantity) * 10_000 < least {
                    bad.push(format!(
                        "R{n} line {at}: {} -> {} off {off}\n{}",
                        was[*at],
                        price[*at],
                        say(&b, &rules)
                    ));
                }
            }
            // One gift step alone: market value of what is given within the cap of the goods bought in that step.
            if let (Some(cap), true) = (r.legal_cap, r.benefit.is_gift()) {
                let market: i128 = if gift {
                    cut.given
                        .iter()
                        .map(|(at, u)| {
                            i128::from(b.items[*at].amount) * i128::from(*u)
                                / i128::from(b.items[*at].quantity)
                        })
                        .sum()
                } else {
                    i128::from(cut.amount)
                };
                let worth: i128 = cut
                    .bought
                    .iter()
                    .map(|(at, u)| {
                        i128::from(b.items[*at].normal) * i128::from(*u)
                            / i128::from(b.items[*at].quantity)
                    })
                    .sum();
                if (market - 3) * 10_000 > worth * i128::from(cap) {
                    bad.push(format!("R{n} gift {market} on {worth}\n{}", say(&b, &rules)));
                }
                for (at, u) in &cut.bought {
                    if cut.given.iter().any(|g| g.0 == *at && g.1 + u > b.items[*at].quantity) {
                        bad.push(format!("R{n} unit both bought and given\n{}", say(&b, &rules)));
                    }
                }
            }
        }
        // Units bought for a gift are never given away later: the paid units of a line cover what each step needed.
        for (n, cut) in &all {
            for (at, u) in &cut.bought {
                if b.items[*at].quantity - given[*at] < *u {
                    bad.push(format!(
                        "R{n} needed {u} of line {at}, paid {}\n{}",
                        b.items[*at].quantity - given[*at],
                        say(&b, &rules)
                    ));
                }
            }
        }
        if bad.len() > 2 {
            break;
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}

/// Trả lại mọi hàng mua để có quà thì món quà vẫn đang mang một phần tiền.
#[test]
fn return_what_earned_the_gift() {
    let mut d = Dice(9);
    let (mut worst, mut shown) = (1.0_f64, String::new());
    for _ in 0..40_000 {
        let n = u128::try_from(d.to(2, 5)).unwrap();
        let b = basket(
            (1..=n)
                .map(|i| {
                    let q = d.to(1, 4);
                    item(i, q, d.to(10_000, 300_000))
                })
                .collect(),
        );
        let c = u128::try_from(d.to(1, 5)).unwrap();
        let rules: Vec<Rule> = (1..=c)
            .map(|i| {
                let mut one = any_rule(&mut d, i, n);
                if d.one_in(2) {
                    one.benefit = give(d.to(1, 2), 1);
                    one.gifts = d.some(n, 3);
                }
                one
            })
            .collect();
        let all = cuts(&b, &rules);
        let mut net: Vec<i64> = b.items.iter().map(|i| i.amount).collect();
        for (_, cut) in &all {
            for (at, off) in &cut.lines {
                net[*at] -= off;
            }
        }
        assert!(net.iter().all(|one| *one >= 0));
        for (_, cut) in &all {
            for (at, _) in &cut.given {
                let ratio = net[*at] as f64 / b.items[*at].amount as f64;
                if ratio < worst {
                    worst = ratio;
                    shown = say(&b, &rules);
                }
            }
        }
    }
    eprintln!("worst share a line with a free unit still carries: {worst}\n{shown}");
    assert!(worst > 0.2, "{worst}\n{shown}");
}

/// Bộ được chọn, so với việc thử riêng từng bộ được phép.
#[test]
fn best_allowed_set() {
    let mut d = Dice(15);
    for _ in 0..3_000 {
        let n = u128::try_from(d.to(1, 4)).unwrap();
        let mut b = basket(
            (1..=n)
                .map(|i| {
                    let q = d.to(1, 4);
                    item(i, q, d.to(10, 300) * 1_000)
                })
                .collect(),
        );
        b.max_codes = usize::try_from(d.to(0, 2)).unwrap();
        if d.one_in(3) {
            b.order_cap = Some(i32::try_from(d.to(5, 60) * 100).unwrap());
        }
        let c = u128::try_from(d.to(1, 6)).unwrap();
        let rules: Vec<Rule> = (1..=c)
            .map(|i| {
                let mut one = any_rule(&mut d, i, n);
                if d.one_in(3) {
                    one.code = Some(format!("C{i}"));
                }
                one.exclusive = d.one_in(5);
                one
            })
            .collect();
        let allowed = |set: &[&Rule]| {
            let codes = set.iter().filter(|r| r.code.is_some()).count();
            let groups: Vec<_> = set.iter().filter_map(|r| r.group.as_ref()).collect();
            codes <= b.max_codes
                && (set.len() < 2 || set.iter().all(|r| !r.exclusive))
                && groups.iter().enumerate().all(|(at, g)| !groups[..at].contains(g))
        };
        let mut best = 0;
        let mut free = b.clone();
        free.max_codes = usize::MAX;
        for mask in 1..(1_usize << rules.len()) {
            let set: Vec<&Rule> = rules
                .iter()
                .enumerate()
                .filter(|one| mask & (1 << one.0) != 0)
                .map(|one| one.1)
                .collect();
            if allowed(&set) {
                let plain: Vec<Rule> = set
                    .into_iter()
                    .map(|r| Rule { exclusive: false, group: None, code: None, ..r.clone() })
                    .collect();
                best = best.max(total(&free, &plain));
            }
        }
        let all = cuts(&b, &rules);
        let used: Vec<&Rule> =
            all.iter().map(|one| &rules[usize::try_from(one.0 - 1).unwrap()]).collect();
        assert!(allowed(&used), "{}", say(&b, &rules));
        assert_eq!(all.iter().map(|one| one.1.amount).sum::<i64>(), best, "{}", say(&b, &rules));
    }
}

/// Amounts at the edge of what may be typed, cents, warnings only: no panic, no broken sums.
#[test]
fn huge() {
    let mut d = Dice(16);
    for round in 0..6_000 {
        let n = u128::try_from(d.to(1, 5)).unwrap();
        let mut b = basket(
            (1..=n)
                .map(|i| {
                    let q = if d.one_in(2) { d.to(1, 100_000) } else { d.to(1, 4) };
                    let unit = if d.one_in(6) { d.to(0, 1) } else { 999_999_999_999_999 / q };
                    let mut one = item(i, q, unit);
                    if d.one_in(3) {
                        one.normal = one.amount + d.to(0, 900_000_000_000_000);
                    }
                    one
                })
                .collect(),
        );
        b.currency = [Currency::VND, Currency::USD][round % 2];
        let rules: Vec<Rule> = (1..=4)
            .map(|i| {
                let mut one = any_rule(&mut d, i, n);
                one.enforce = !d.one_in(4);
                if d.one_in(3) {
                    one.legal_cap = None;
                }
                if let Benefit::Amount(off) | Benefit::AmountEach(off) = &mut one.benefit {
                    *off = d.to(1, 999_999_999_999_999);
                }
                one
            })
            .collect();
        let mut net: Vec<i64> = b.items.iter().map(|i| i.amount).collect();
        for (_, cut) in cuts(&b, &rules) {
            assert_eq!(cut.lines.iter().map(|one| one.1).sum::<i64>(), cut.amount);
            for (at, off) in &cut.lines {
                net[*at] -= off;
                assert!(*off > 0 && net[*at] >= 0);
            }
        }
    }
}

/// Mua 2 tặng 1: hàng mẫu giá 0 trong giỏ không chiếm chỗ của món được tặng.
#[test]
fn free_sample_kills_the_gift() {
    let gift = [rule(1, give(2, 1))];
    let without = basket(vec![item(1, 3, 100_000)]);
    let with = basket(vec![item(1, 3, 100_000), item(2, 1, 0)]);
    assert_eq!(
        (total(&without, &gift), total(&with, &gift)),
        (100_000, 100_000),
        "{}",
        say(&with, &gift)
    );
}

/// Như trên, món về 0 đồng vì một chương trình giảm 100% (đợt tập trung).
#[test]
fn item_already_at_zero_kills_the_gift() {
    let free = Rule {
        include: set(&[2]),
        legal_cap: Some(10_000),
        cut_cap: Some(10_000),
        priority: 1,
        ..rule(1, Benefit::Percent(10_000))
    };
    let gift =
        Rule { priority: 2, legal_cap: Some(10_000), cut_cap: Some(10_000), ..rule(2, give(2, 1)) };
    let all = basket(vec![item(1, 3, 100_000), item(2, 1, 20_000)]);
    let rules = [free, gift];
    assert_eq!(total(&all, &rules), 120_000, "{}", say(&all, &rules));
}

/// Giảm 50% X, và mua 2 tặng 1 trên mọi hàng: món tặng là món rẻ nhất theo giá bán, chương trình nào đứng trước cũng vậy.
#[test]
fn cut_item_picked_as_gift_breaks_the_limit() {
    let cut = Rule { include: set(&[1]), priority: 1, ..rule(1, Benefit::Percent(5_000)) };
    let gift = Rule { priority: 2, ..rule(2, give(2, 1)) };
    let all = basket(vec![item(1, 1, 100_000), item(2, 2, 60_000)]);
    let first = [cut.clone(), gift.clone()];
    let last = [Rule { priority: 3, ..cut }, gift];
    assert_eq!(
        (total(&all, &first), total(&all, &last)),
        (110_000, 110_000),
        "{}",
        say(&all, &first)
    );
}

/// Ngân sách còn 9.500: đứng một mình cần 10.000, đứng sau khoản khác chỉ cần 9.000.
#[test]
fn budget_alone_or_together() {
    let first = Rule { priority: 1, ..rule(1, Benefit::Percent(1_000)) };
    let second = Rule { priority: 2, budget_left: Some(9_500), ..rule(2, Benefit::Percent(1_000)) };
    let all = basket(vec![item(1, 1, 100_000)]);
    let rules = [first, second];
    assert_eq!(total(&all, &rules), 19_000, "{}", say(&all, &rules));
}

/// Quà khai giá vốn và quà thường trên cùng một món mua: chỉ một trong hai, chương trình nào lập trước cũng vậy.
#[test]
fn exempt_gift_order() {
    let plain = |n| Rule { include: set(&[1]), gifts: set(&[2]), ..rule(n, give(1, 1)) };
    let exempt =
        |n| Rule { include: set(&[1]), gifts: set(&[3]), legal_cap: None, ..rule(n, give(1, 1)) };
    let all = basket(vec![item(1, 1, 100_000), item(2, 1, 50_000), item(3, 1, 20_000)]);
    let one = [plain(1), exempt(2)];
    let two = [exempt(1), plain(2)];
    assert_eq!(total(&all, &one), total(&all, &two), "{}\n{}", say(&all, &one), say(&all, &two));
}

/// Quà khai theo giá vốn mà kho biết giá vốn: món nào tặng hẳn thì tổng của số nhỏ hơn giữa giá vốn và giá bán không quá trần trên hàng phải mua; và quà bị hạ thì số tiền không đổi khi giá vốn
/// đổi, nên không ai suy ra được nó.
#[test]
fn law_at_cost() {
    let mut d = Dice(31);
    let (mut whole, mut cut) = (0, 0);
    for _ in 0..30_000 {
        let n = u128::try_from(d.to(2, 5)).unwrap();
        let items: Vec<Item> = (1..=n)
            .map(|i| {
                let q = d.to(1, 5);
                let mut one = item(i, q, d.to(10_000, 300_000));
                one.cost = (!d.one_in(4)).then(|| d.to(0, 400_000));
                one
            })
            .collect();
        let mut one = Rule { cut_cap: Some(5_000), ..rule(1, give(d.to(1, 3), d.to(1, 2))) };
        (one.legal_cap, one.cost_cap) = (None, Some(5_000));
        one.include = d.some(n, 2);
        one.gifts = d.some(n, 3);
        let b = basket(items.clone());
        let Some((_, step)) = cuts(&b, std::slice::from_ref(&one)).into_iter().next() else {
            continue;
        };
        let part = |of: i64, at: usize, units: i64| {
            i128::from(of) * i128::from(units) / i128::from(b.items[at].quantity)
        };
        let normal: i128 =
            step.bought.iter().map(|(at, units)| part(b.items[*at].normal, *at, *units)).sum();
        if !step.given.is_empty() {
            whole += 1;
            let worth = |(at, units): &(usize, i64)| {
                let item = &b.items[*at];
                item.cost.map_or(0, |cost| part(cost.min(item.amount), *at, *units))
            };
            let worth: i128 = step.given.iter().map(worth).sum();
            assert!((worth - 5) * 2 <= normal, "{worth} on {normal}\n{}", say(&b, &[one]));
        } else {
            cut += 1;
            let mut dearer = items;
            for item in &mut dearer {
                item.cost = item.cost.map(|cost| cost.saturating_mul(3) + 1);
            }
            let again = cuts(&basket(dearer), std::slice::from_ref(&one));
            assert_eq!(again[0].1, step, "{}", say(&b, &[one]));
        }
    }
    assert!(whole > 1_000 && cut > 1_000, "{whole} {cut}");
}
