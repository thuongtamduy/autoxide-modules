//! Đối chiếu `engine` với một phép tính viết lại, coi từng MÓN là một vật riêng; và các giỏ đã từng làm nó tính sai.
mod one_by_one;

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
fn item(n: u128, count: i64, amount: i64) -> Item {
    Item {
        variant_id: key(n),
        product_id: key(100 + n),
        quantity: count,
        amount,
        normal: amount,
        market: None,
        cost: None,
        from_price_list: false,
        tax: TaxTreatment::NotSubject,
        tags: BTreeSet::from([key(n), key(100 + n)]),
        inside: BTreeSet::new(),
        promotable: true,
    }
}
fn basket(items: Vec<Item>) -> Basket {
    let day = autoxide_kernel::time::Date::parse_from_str("2026-08-20", "%Y-%m-%d").unwrap();
    let policy = RuleBook::vietnam().unwrap().policy_on(day).unwrap();
    Basket::new(Currency::VND, policy, items)
}
fn rule(n: u128, benefit: Benefit) -> Rule {
    Rule {
        id: key(1000 + n),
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
        cost_cap: None,
        enforce: true,
        closed: None,
    }
}
fn set(ids: &[u128]) -> BTreeSet<Uuid> {
    ids.iter().map(|n| key(*n)).collect()
}
fn give(buy: i64, get: i64) -> Benefit {
    Benefit::BuyGet { buy, get, percent: 10_000, max_sets: None }
}
fn half(buy: i64, get: i64) -> Benefit {
    Benefit::BuyGet { buy, get, percent: 5_000, max_sets: None }
}

/// (vị trí chương trình, khoản giảm) đúng thứ tự trừ.
fn cuts(basket: &Basket, rules: &[Rule]) -> Vec<(usize, Cut)> {
    let steps = goods(basket, rules).unwrap();
    steps.into_iter().filter_map(|step| Some((step.rule, step.result.ok()?))).collect()
}
fn off(basket: &Basket, rules: &[Rule]) -> i64 {
    cuts(basket, rules).iter().map(|one| one.1.amount).sum()
}

/// "Món thứ hai nửa giá" rồi giảm 30%. Hai món khác nhau: từng món giữ nửa giá của nó. Hai món CÙNG biến thể là hai vật như nhau, chỉ có một giá chung: xét cả dòng.
#[test]
fn mon_thu_hai_nua_gia_roi_giam_them() {
    let rules = [rule(1, half(1, 1)), rule(2, Benefit::Percent(3_000))];
    let two_lines = basket(vec![item(1, 1, 100_000), item(2, 1, 100_000)]);
    let one_line = basket(vec![item(1, 2, 200_000)]);
    assert_eq!(off(&two_lines, &rules), 80_000, "70.000 + 50.000");
    assert_eq!(off(&one_line, &rules), 95_000, "200.000 - 50.000 - 45.000: còn trên nửa giá");
}

/// Quà khai giá vốn (không hạn mức quà) mà bị trần của chương trình hạ xuống thì là giảm giá.
#[test]
fn qua_gia_von_bi_tran_ha_xuong() {
    let gift = Rule {
        legal_cap: None,
        cut_cap: Some(5_000),
        gifts: set(&[2]),
        include: set(&[1]),
        cap: Some(80_000),
        ..rule(1, give(1, 1))
    };
    let two = basket(vec![item(1, 1, 200_000), item(2, 1, 100_000)]);
    let all = cuts(&two, &[gift]);
    assert!(all[0].1.given.is_empty());
    assert!(all[0].1.amount <= 50_000, "món tặng bán 20.000, dưới nửa giá: {all:?}");
}

/// P1 (50%) tặng G cho mỗi A; P2 không hạn mức tặng bớt A: quà của P1 phải còn trong 50% giá những A phải trả tiền.
#[test]
fn han_muc_khac_nhau() {
    for cap in [Some(10_000), None] {
        let first = Rule { gifts: set(&[2]), include: set(&[1]), ..rule(1, give(1, 1)) };
        let second =
            Rule { include: set(&[1]), legal_cap: cap, cut_cap: cap, ..rule(2, give(1, 1)) };
        let two = basket(vec![item(1, 4, 400_000), item(2, 4, 200_000)]);
        let all = cuts(&two, &[first, second]);
        let given: i64 =
            all.iter().flat_map(|one| &one.1.given).filter(|one| one.0 == 0).map(|one| one.1).sum();
        let own: i64 = all
            .iter()
            .filter(|one| one.0 == 0)
            .flat_map(|one| &one.1.charged)
            .map(|one| one.1)
            .sum();
        assert!(
            own <= (4 - given) * 50_000,
            "{cap:?}: quà {own} trên {} món A trả tiền",
            4 - given
        );
    }
}

/// A mang một món quà nhỏ, còn nhiều hạn mức; chương trình thứ hai vẫn phải tặng hẳn được nhờ A.
#[test]
fn mon_dat_nhat_da_mang_qua_nho() {
    let first = Rule { gifts: set(&[3]), include: set(&[1]), ..rule(1, give(1, 1)) };
    let second = Rule { gifts: set(&[4]), include: set(&[1, 2]), ..rule(2, give(1, 1)) };
    let all = basket(vec![
        item(1, 1, 20_000_000),
        item(2, 1, 10_000),
        item(3, 1, 50_000),
        item(4, 1, 20_000),
    ]);
    assert_eq!(off(&all, std::slice::from_ref(&second)), 20_000);
    assert_eq!(off(&all, &[first, second]), 70_000);
}

/// Mua 4 A tặng G; mua 3 tặng 1 A. Bốn A, trả tiền ba: không đủ bốn món MUA để có G, dù chương trình nào xét trước.
#[test]
fn mon_duoc_tang_khong_lam_ra_qua_khac() {
    let all = basket(vec![item(1, 4, 400_000), item(2, 1, 10_000)]);
    let g = |n| Rule { gifts: set(&[2]), include: set(&[1]), ..rule(n, give(4, 1)) };
    let own = |n| Rule { include: set(&[1]), ..rule(n, give(3, 1)) };
    let gift_first = off(&all, &[g(1), own(2)]);
    let own_first = off(&all, &[own(1), g(2)]);
    assert_eq!((gift_first, own_first), (100_000, 100_000));
}

struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % sides
    }
    fn within(&mut self, low: i64, high: i64) -> i64 {
        low + i64::try_from(self.roll(u64::try_from(high - low + 1).unwrap())).unwrap()
    }
    fn some(&mut self, lines: u128) -> BTreeSet<Uuid> {
        (1..=lines).filter(|_| self.roll(2) == 0).map(key).collect()
    }
}

fn random_basket(d: &mut Dice, odd: bool) -> Basket {
    let lines = d.within(1, 4);
    let items = (1..=lines).map(|n| {
        let count = if odd && d.roll(8) == 0 { d.within(1_000, 100_000) } else { d.within(1, 6) };
        let price =
            if odd && d.roll(8) == 0 { 0 } else { d.within(10, 300) * 1_000 + d.within(0, 999) };
        let mut one = item(u128::try_from(n).unwrap(), count, price * count);
        if d.roll(3) == 0 {
            one.normal = (price + d.within(0, price)) * count;
        }
        one.tax = [
            TaxTreatment::NotSubject,
            TaxTreatment::Rate("8%".parse().unwrap()),
            TaxTreatment::Rate("5%".parse().unwrap()),
        ][usize::try_from(d.roll(3)).unwrap()];
        one
    });
    let mut all = basket(items.collect());
    if d.roll(4) == 0 {
        all.order_cap = Some(i32::try_from(d.within(500, 6_000)).unwrap());
    }
    all.max_codes = usize::try_from(d.within(0, 2)).unwrap();
    all
}

fn random_rule(d: &mut Dice, n: u128, lines: u128, caps: &[Option<i32>], cheaper: bool) -> Rule {
    let benefit = match d.roll(if cheaper { 7 } else { 6 }) {
        0 => Benefit::Percent(i32::try_from(d.within(1, 6_000)).unwrap()),
        1 => Benefit::Amount(d.within(1, 300_000)),
        2 => Benefit::AmountEach(d.within(1, 60_000)),
        3 | 4 => Benefit::BuyGet {
            buy: d.within(1, 4),
            get: d.within(1, 2),
            percent: 10_000,
            max_sets: (d.roll(3) == 0).then(|| d.within(1, 2)),
        },
        5 => Benefit::Tiers {
            by: [CountBy::Variant, CountBy::Product, CountBy::All]
                [usize::try_from(d.roll(3)).unwrap()],
            steps: vec![
                Tier {
                    from: 2,
                    price: TierPrice::Percent(i32::try_from(d.within(1, 4_000)).unwrap()),
                },
                Tier { from: 5, price: TierPrice::Each(d.within(0, 200_000)) },
            ],
        },
        _ => Benefit::BuyGet {
            buy: d.within(1, 2),
            get: 1,
            percent: i32::try_from(d.within(1, 9_000)).unwrap(),
            max_sets: None,
        },
    };
    let mut one = rule(n, benefit);
    one.priority = i32::try_from(d.roll(3)).unwrap();
    one.legal_cap = caps[usize::try_from(d.roll(u64::try_from(caps.len()).unwrap())).unwrap()];
    one.cut_cap = one.legal_cap;
    if d.roll(2) == 0 {
        one.include = d.some(lines);
    }
    if matches!(one.benefit, Benefit::BuyGet { .. }) && d.roll(2) == 0 {
        one.gifts = d.some(lines);
    }
    if d.roll(6) == 0 {
        one.cap = Some(d.within(1, 100_000));
    }
    if d.roll(8) == 0 {
        one.budget_left = Some(d.within(1, 200_000));
    }
    if d.roll(6) == 0 {
        one.group = Some(["x", "y"][usize::try_from(d.roll(2)).unwrap()].into());
    }
    if d.roll(8) == 0 {
        one.exclusive = true;
    }
    if d.roll(5) == 0 {
        one.code = Some(format!("C{n}"));
    }
    if d.roll(5) == 0 {
        one.min_quantity = d.within(1, 5);
    }
    one
}

/// Lỗi của kết quả `all`, tính lại từ hợp đồng.
fn faults(basket: &Basket, rules: &[Rule], all: &[(usize, Cut)]) -> Vec<String> {
    let mut found = Vec::new();
    let lines = basket.items.len();
    let (mut own, mut net) = (vec![0_i64; lines], vec![0_i64; lines]);
    let mut given = vec![0_i64; lines];
    let mut in_set = vec![false; lines];
    for (at, cut) in all {
        let r = &rules[*at];
        if cut.lines.iter().map(|o| o.1).sum::<i64>() != cut.amount
            || cut.own.iter().map(|o| o.1).sum::<i64>() != cut.amount
        {
            found.push(format!("tổng: {cut:?}"));
        }
        if cut.amount <= 0 || cut.lines.iter().any(|o| o.1 <= 0) {
            found.push(format!("số âm hay 0: {cut:?}"));
        }
        if r.cap.is_some_and(|c| cut.amount > c) || r.budget_left.is_some_and(|c| cut.amount > c) {
            found.push(format!("vượt trần: {cut:?}"));
        }
        for (l, o) in &cut.own {
            own[*l] += o;
            let i = &basket.items[*l];
            let covers = r.include.is_empty() || !i.tags.is_disjoint(&r.include);
            let gifted = !i.tags.is_disjoint(&r.gifts);
            if !(covers || gifted) {
                found.push(format!("giảm hàng ngoài: {cut:?}"));
            }
        }
        for (l, o) in &cut.lines {
            net[*l] += o;
        }
        for (l, _) in cut.bought.iter().chain(&cut.reduced) {
            in_set[*l] = true;
        }
        for (l, n) in &cut.given {
            given[*l] += n;
        }
    }
    let whole: i64 = basket.items.iter().map(|i| i.amount).sum();
    let total: i64 = all.iter().map(|o| o.1.amount).sum();
    if basket
        .order_cap
        .is_some_and(|c| i128::from(total) * 10_000 > i128::from(whole) * i128::from(c))
    {
        found.push("vượt trần đơn".into());
    }
    // Quà của các chương trình có trần 50% trên một dòng: trong 50% giá các món trả tiền của dòng đó.
    for l in 0..lines {
        let i = &basket.items[l];
        let paid = i.quantity - given[l];
        if own[l] > i.amount || net[l] > i.amount || paid < 0 {
            found.push(format!("dòng {l} âm"));
        }
        if !in_set[l] && own[l] != net[l] {
            found.push(format!("dòng {l} ngoài bộ mà mang tiền quà"));
        }
        let kept = i128::from(i.normal) * i128::from(paid) / i128::from(i.quantity);
        for cap in [5_000_i64, 10_000] {
            let load: i64 = all
                .iter()
                .filter(|o| {
                    rules[o.0].enforce && rules[o.0].legal_cap.is_some_and(|c| i64::from(c) <= cap)
                })
                .flat_map(|o| &o.1.charged)
                .filter(|o| o.0 == l)
                .map(|o| o.1)
                .sum();
            if i128::from(load) * 10_000 > (kept + 2) * i128::from(cap) + 30_000 {
                found.push(format!("quà {load} trên hàng mua {kept} của dòng {l}, trần {cap}"));
            }
        }
        // Giảm giá: tiền còn của các món trả tiền.
        if rules.iter().all(|r| r.enforce && r.legal_cap == Some(5_000)) && i.amount * 2 >= i.normal
        {
            let left = i.amount - own[l];
            if i128::from(left) * 2 + 3 < kept {
                found.push(format!("dòng {l} còn {left} trên {kept}"));
            }
        }
    }
    // Mỗi món tặng còn mang tiền khi bộ của nó còn tiền: không ai trả hàng mua mà giữ quà không mất gì.
    for (_, cut) in all {
        let left = |l: usize| basket.items[l].amount - net[l];
        let paid: i64 = cut.bought.iter().map(|o| left(o.0)).sum();
        for (l, _) in &cut.given {
            if paid > 100_000
                && cut.own.iter().any(|o| o.0 == *l && o.1 > 1_000)
                && basket.items[*l].amount > 20_000 * basket.items[*l].quantity
                && left(*l) < 100
            {
                found.push(format!("quà dòng {l} không mang đồng nào, bộ còn {paid}"));
            }
        }
    }
    found
}

fn fuzz(seed: u64, rounds: usize, caps: &[Option<i32>], cheaper: bool, odd: bool) {
    let mut d = Dice(seed);
    let (mut bad, mut shown) = (0, Vec::new());
    let mut kinds: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for round in 0..rounds {
        let all = random_basket(&mut d, odd);
        let lines = u128::try_from(all.items.len()).unwrap();
        let count = d.within(1, 5);
        let rules: Vec<Rule> = (1..=count)
            .map(|n| random_rule(&mut d, u128::try_from(n).unwrap(), lines, caps, cheaper))
            .collect();
        let steps = match goods(&all, &rules) {
            Ok(steps) => steps,
            Err(error) => panic!("{round}: {error:?}\n{all:#?}\n{rules:#?}"),
        };
        let done: Vec<(usize, Cut)> =
            steps.into_iter().filter_map(|s| Some((s.rule, s.result.ok()?))).collect();
        let mut wrong = faults(&all, &rules, &done);
        // Bớt đi chương trình nào cũng không được lợi hơn.
        let total: i64 = done.iter().map(|o| o.1.amount).sum();
        for out in 1..(1_usize << rules.len()) {
            let fewer: Vec<Rule> = rules
                .iter()
                .enumerate()
                .filter(|(at, _)| out & (1 << at) == 0)
                .map(|(_, r)| r.clone())
                .collect();
            let less = off(&all, &fewer);
            if less > total {
                wrong.push(format!("bỏ {out:b} thì được {less} > {total}"));
                break;
            }
        }
        for one in &wrong {
            let kind: String = one.chars().filter(|c| !c.is_ascii_digit()).take(14).collect();
            *kinds.entry(kind).or_insert(0) += 1;
        }
        if !wrong.is_empty() {
            bad += 1;
            if shown.len() < 2 {
                let goods: Vec<_> =
                    all.items.iter().map(|i| (i.quantity, i.amount, i.normal)).collect();
                let plans: Vec<_> = rules
                    .iter()
                    .map(|r| {
                        format!(
                            "{:?} in{:?} gifts{:?} p{} cap{:?} law{:?}",
                            r.benefit,
                            r.include.iter().map(|x| x.as_u128()).collect::<Vec<_>>(),
                            r.gifts.iter().map(|x| x.as_u128()).collect::<Vec<_>>(),
                            r.priority,
                            r.cap,
                            r.legal_cap
                        )
                    })
                    .collect();
                shown.push(format!("{wrong:?}\n  {goods:?}\n  {plans:#?}\n  {done:?}"));
            }
        }
    }
    assert!(bad == 0, "{bad}/{rounds} {kinds:?}\n{}", shown.join("\n\n"));
}

/// Trần trên cả DÒNG, không xét từng món: phải sạch.
#[test]
fn ngau_nhien_tran_50() {
    fuzz(11, 30_000, &[Some(5_000)], true, false);
}

#[test]
fn ngau_nhien_tran_100() {
    fuzz(12, 20_000, &[Some(10_000)], true, false);
}

#[test]
fn ngau_nhien_khong_tran() {
    fuzz(13, 20_000, &[None], true, true);
}

#[test]
fn ngau_nhien_tran_50_gia_la() {
    fuzz(14, 20_000, &[Some(5_000)], true, true);
}

/// P2 hạn mức 100% (đợt tập trung).
#[test]
fn han_muc_khac_nhau_mot_bo() {
    let first = Rule { gifts: set(&[2]), include: set(&[1]), ..rule(1, give(1, 1)) };
    let second = Benefit::BuyGet { buy: 1, get: 1, percent: 10_000, max_sets: Some(1) };
    let second = Rule {
        include: set(&[1]),
        legal_cap: Some(10_000),
        cut_cap: Some(10_000),
        ..rule(2, second)
    };
    let two = basket(vec![item(1, 4, 400_000), item(2, 4, 200_000)]);
    let all = cuts(&two, &[first, second]);
    let given: i64 =
        all.iter().flat_map(|one| &one.1.given).filter(|one| one.0 == 0).map(|one| one.1).sum();
    let own: i64 =
        all.iter().filter(|one| one.0 == 0).flat_map(|one| &one.1.charged).map(|one| one.1).sum();
    assert!(own <= (4 - given) * 50_000, "quà {own} trên {} món A trả tiền: {all:?}", 4 - given);
}

#[test]
fn ngau_nhien_tran_lan_lon() {
    fuzz(3, 20_000, &[Some(5_000), Some(10_000), None], true, false);
}

#[test]
fn ngau_nhien_gia_0_so_luong_lon() {
    fuzz(4, 10_000, &[Some(5_000), Some(10_000), None], true, true);
}

#[test]
fn moi_gia_bang_0() {
    // Mọi giá 0: không lỗi, không giảm gì.
    let zero = basket(vec![item(1, 3, 0), item(2, 1, 0)]);
    for benefit in [
        Benefit::Percent(1_000),
        Benefit::Amount(5),
        Benefit::AmountEach(5),
        give(2, 1),
        half(1, 1),
    ] {
        let steps = goods(&zero, &[rule(1, benefit)]).unwrap();
        assert_eq!(steps[0].result, Err(Reason::NothingLeft));
    }
}

/// Hàng giữa đã được tặng hết; mua 3 tặng 1 phải tặng món rẻ nhất còn lại, dù ID nào.
#[test]
fn mon_re_nhat_con_lai() {
    let of = |small: u128, dear: u128, cheap: u128| {
        let first = Rule { include: set(&[dear]), gifts: set(&[small]), ..rule(1, give(1, 1)) };
        let all =
            basket(vec![item(dear, 4, 400_000), item(small, 1, 20_000), item(cheap, 1, 60_000)]);
        off(&all, &[first, rule(2, give(3, 1))])
    };
    assert_eq!((of(1, 2, 3), of(2, 1, 3)), (80_000, 80_000));
}

/// Nhiều dòng: phép so không nhất quán làm `sort_by` của Rust panic.
#[test]
fn nhieu_dong() {
    let mut d = Dice(9);
    let mut panics = 0;
    for _ in 0..2_000 {
        let count = u128::try_from(d.within(21, 100)).unwrap();
        let all = basket((1..=count).map(|n| item(n, 1, d.within(10, 300) * 1_000)).collect());
        let rules = [rule(1, give(2, 1)), rule(2, give(4, 1))];
        let run = std::panic::catch_unwind(|| goods(&all, &rules).map(|_| ()));
        panics += usize::from(run.is_err());
    }
    assert_eq!(panics, 0, "trong 2.000 giỏ 21-100 dòng");
}

/// Phí giao và quà cùng một hạn mức; nhiều nhất một khoản, là khoản lợi nhất.
#[test]
fn phi_giao() {
    let mut d = Dice(21);
    for _ in 0..30_000 {
        let all = random_basket(&mut d, false);
        let lines = u128::try_from(all.items.len()).unwrap();
        let mut rules: Vec<Rule> =
            (1..=3).map(|n| random_rule(&mut d, n, lines, &[Some(5_000)], true)).collect();
        for n in 4..=5 {
            let mut one = random_rule(&mut d, n, lines, &[Some(5_000)], false);
            one.benefit = if d.roll(2) == 0 {
                Benefit::ShippingPercent(i32::try_from(d.within(1, 10_000)).unwrap())
            } else {
                Benefit::ShippingAmount(d.within(1, 90_000))
            };
            (one.gifts, one.group, one.exclusive) = (BTreeSet::new(), None, false);
            rules.push(one);
        }
        let fee = d.within(0, 80_000);
        let steps = goods(&all, &rules).unwrap();
        let on_fee = shipping(&all, &rules, &steps, fee).unwrap();
        let taken: Vec<(usize, i64)> =
            on_fee.iter().filter_map(|s| Some((s.rule, s.result.as_ref().ok()?.amount))).collect();
        assert!(taken.len() <= 1 && taken.iter().all(|t| t.1 > 0 && t.1 <= fee));
        let done: Vec<&Cut> = steps.iter().filter_map(|s| s.result.as_ref().ok()).collect();
        let mut best = 0;
        for r in &rules[3..] {
            let mine: Vec<usize> = (0..all.items.len())
                .filter(|l| r.include.is_empty() || !all.items[*l].tags.is_disjoint(&r.include))
                .collect();
            let units: i64 = mine.iter().map(|l| all.items[*l].quantity).sum();
            if mine.is_empty() || units < r.min_quantity {
                continue;
            }
            let wish = match r.benefit {
                Benefit::ShippingPercent(p) => (fee * i64::from(p) * 2 + 10_000) / 20_000,
                Benefit::ShippingAmount(a) => a.min(fee),
                _ => unreachable!(),
            };
            let mut half = 0.0;
            for l in &mine {
                let free: i64 =
                    done.iter().flat_map(|c| &c.given).filter(|g| g.0 == *l).map(|g| g.1).sum();
                half += (all.items[*l].normal * (all.items[*l].quantity - free)
                    / all.items[*l].quantity) as f64
                    / 2.0;
                half -= done
                    .iter()
                    .flat_map(|c| &c.charged)
                    .filter(|g| g.0 == *l)
                    .map(|g| g.1)
                    .sum::<i64>() as f64;
            }
            let own = wish.min(r.cap.unwrap_or(i64::MAX)).min(half.max(0.0) as i64);
            if r.budget_left.is_none_or(|b| own <= b) {
                best = best.max(own);
            }
        }
        let got = taken.first().map_or(0, |t| t.1);
        assert!((got - best).abs() <= 2, "{got} {best}\n{all:?}\n{rules:?}");
    }
}

/// Chừng chục chương trình: thêm một khuyến mại không làm ai được giảm ít hơn.
#[test]
fn chung_chuc_chuong_trinh() {
    let mut d = Dice(5);
    let mut worse = Vec::new();
    for round in 0..150 {
        let lines = 20;
        let all = basket((1..=lines).map(|n| item(n, 1, d.within(10, 300) * 1_000)).collect());
        let rules: Vec<Rule> = (1..=10)
            .map(|n| {
                let mut one = random_rule(&mut d, n, lines, &[Some(5_000)], true);
                if matches!(one.benefit, Benefit::BuyGet { .. }) {
                    one.benefit = Benefit::Percent(700);
                }
                one.gifts = BTreeSet::new();
                one.group = (d.roll(2) == 0)
                    .then(|| ["x", "y", "z"][usize::try_from(d.roll(3)).unwrap()].to_owned());
                one
            })
            .collect();
        let total = off(&all, &rules);
        for out in 0..rules.len() {
            let mut fewer = rules.clone();
            fewer.remove(out);
            let less = off(&all, &fewer);
            if less > total {
                worse.push((round, out, less, total));
                break;
            }
        }
    }
    assert!(worse.is_empty(), "{} trên 150: {:?}", worse.len(), &worse[..worse.len().min(4)]);
}

/// 200 chương trình, 100 dòng: bao lâu.
#[test]
fn thoi_gian() {
    let mut d = Dice(5);
    let all = basket((1..=100).map(|n| item(n, 1, d.within(10, 300) * 1_000)).collect());
    let rules: Vec<Rule> = (1..=200)
        .map(|n| rule(n, if n % 2 == 0 { Benefit::Percent(30) } else { Benefit::AmountEach(100) }))
        .collect();
    let from = std::time::Instant::now();
    goods(&all, &rules).unwrap();
    let many = from.elapsed();
    let small = basket((1..=5).map(|n| item(n, 1, 100_000)).collect());
    let from = std::time::Instant::now();
    goods(&small, &rules[..11]).unwrap();
    let whole = from.elapsed();
    assert!(many.as_millis() < 5_000 && whole.as_millis() < 5_000, "{many:?} {whole:?}");
}

/// Số rất lớn.
#[test]
fn so_rat_lon() {
    let mut d = Dice(6);
    for _ in 0..3_000 {
        let all = basket(
            (1..=3)
                .map(|n| {
                    let q = d.within(1, 100_000);
                    item(n, q, 300_000_000_000_000 / q * q)
                })
                .collect(),
        );
        let rules: Vec<Rule> =
            (1..=4).map(|n| random_rule(&mut d, n, 3, &[Some(5_000), None], true)).collect();
        let done = cuts(&all, &rules);
        assert!(done.iter().all(|c| c.1.amount > 0));
    }
}

/// Chỉ cảnh báo, và tiền có xu: không lỗi, không hạ gì, nói đúng phần vượt.
#[test]
fn chi_canh_bao_va_usd() {
    let mut d = Dice(31);
    for _ in 0..20_000 {
        let mut all = random_basket(&mut d, true);
        all.currency = Currency::USD;
        let lines = u128::try_from(all.items.len()).unwrap();
        let rules: Vec<Rule> = (1..=4)
            .map(|n| Rule { enforce: false, ..random_rule(&mut d, n, lines, &[Some(5_000)], true) })
            .collect();
        let wrong = faults(&all, &rules, &cuts(&all, &rules));
        assert!(wrong.is_empty(), "{wrong:?}");
    }
    let one = |amount, normal| {
        let mut i = item(1, 2, amount);
        i.normal = normal;
        basket(vec![i])
    };
    let warn = Rule { enforce: false, ..rule(1, Benefit::Percent(6_000)) };
    assert_eq!(cuts(&one(200_000, 200_000), std::slice::from_ref(&warn))[0].1.over, 20_000);
    assert_eq!(cuts(&one(150_000, 200_000), std::slice::from_ref(&warn))[0].1.over, 40_000);
    let gift = Rule { enforce: false, ..rule(1, give(1, 1)) };
    let cut = &cuts(&one(200_000, 200_000), &[gift])[0].1;
    assert_eq!((cut.amount, cut.over), (100_000, 50_000));
}

/// Chế độ cảnh báo: mua bếp tặng nồi, mua nồi tặng muỗng; không ai được cả hai mà trả lại bếp vẫn giữ muỗng không mất gì.
#[test]
fn qua_cua_qua_che_do_canh_bao() {
    let all = basket(vec![item(1, 1, 5_000_000), item(2, 1, 1_000_000), item(3, 1, 200_000)]);
    let warn = |r: Rule| Rule { enforce: false, ..r };
    let first = warn(Rule { include: set(&[2]), gifts: set(&[3]), ..rule(1, give(1, 1)) });
    let second = warn(Rule { include: set(&[1]), gifts: set(&[2]), ..rule(2, give(1, 1)) });
    let off: i64 = cuts(&all, &[first, second])
        .iter()
        .flat_map(|c| &c.1.lines)
        .filter(|l| l.0 == 2)
        .map(|l| l.1)
        .sum();
    assert!(off < 200_000, "muỗng không mang đồng nào: {off}");
}
