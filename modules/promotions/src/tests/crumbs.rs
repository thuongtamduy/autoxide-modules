//! Lệch một đơn vị nhỏ nhất vì làm tròn thì không nói; vượt thật ở dù chỉ một dòng thì phải nói. Số tiền không bao giờ quá hạn mức.
use std::collections::BTreeSet;

use autoxide_kernel::currency::Currency;
use modules_money::{RuleBook, TaxTreatment};
use uuid::Uuid;

use crate::engine::{Basket, Benefit, Item, Rule, goods};

fn cut(
    currency: Currency,
    items: &[(i64, i64)],
    benefit: Benefit,
    enforce: bool,
) -> crate::engine::Cut {
    let day = autoxide_kernel::time::Date::parse_from_str("2026-08-20", "%Y-%m-%d").unwrap();
    let policy = RuleBook::vietnam().unwrap().policy_on(day).unwrap();
    let items = items.iter().enumerate().map(|(at, (amount, normal))| {
        let id = Uuid::from_u128(1 + at as u128);
        Item {
            variant_id: id,
            product_id: id,
            quantity: 1,
            amount: *amount,
            normal: *normal,
            market: None,
            cost: None,
            from_price_list: false,
            tax: TaxTreatment::NotSubject,
            tags: BTreeSet::from([id]),
            inside: BTreeSet::new(),
            promotable: true,
        }
    });
    let basket = Basket::new(currency, policy, items.collect());
    let rule = Rule {
        id: Uuid::from_u128(99),
        title: "x".into(),
        title_en: None,
        benefit,
        cap: None,
        include: BTreeSet::new(),
        exclude: BTreeSet::new(),
        gifts: BTreeSet::new(),
        min_amount: 0,
        min_quantity: 0,
        priority: 1,
        exclusive: false,
        group: None,
        with_price_lists: false,
        code: None,
        code_id: None,
        budget_left: None,
        legal_cap: Some(5000),
        cut_cap: Some(5000),
        cost_cap: None,
        enforce,
        closed: None,
    };
    goods(&basket, &[rule]).unwrap().remove(0).result.unwrap()
}

/// Sáu mươi dòng, chỉ một dòng vượt thật.
#[test]
fn real_excess_on_one_line() {
    // Dòng đầu đã giảm sẵn 1,00 ở `catalog`, nên thêm 50% là quá 0,50.
    let mut items = vec![(10_000, 10_000); 60];
    items[0] = (9_900, 10_000);
    for enforce in [true, false] {
        let cut = cut(Currency::USD, &items, Benefit::Percent(5000), enforce);
        assert!(
            if enforce { !cut.lowered.is_empty() } else { cut.over > 0 },
            "0.50 USD past the limit on ONE line, and nothing says so"
        );
    }
}

/// Số tiền giảm không bao giờ quá hạn mức, và phần không nói ra nhiều nhất một đơn vị mỗi dòng.
#[test]
fn never_past_the_limit() {
    let mut seed = 7u64;
    let mut next = |most: i64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        i64::try_from((seed >> 33) % u64::try_from(most).unwrap()).unwrap()
    };
    for _ in 0..3000 {
        let count = 1 + next(6);
        let items: Vec<(i64, i64)> = (0..count)
            .map(|_| {
                let normal = 1_000 + next(5000);
                (normal - next(400), normal)
            })
            .collect();
        for benefit in [
            Benefit::Percent(1 + i32::try_from(next(10_000)).unwrap()),
            Benefit::Amount(1 + next(12_000)),
            Benefit::AmountEach(1 + next(4000)),
        ] {
            let (strict, warn) = (
                cut(Currency::USD, &items, benefit.clone(), true),
                cut(Currency::USD, &items, benefit.clone(), false),
            );
            let mut past = 0;
            for (at, off) in &strict.lines {
                assert!(
                    items[*at].0 - off >= items[*at].1 - items[*at].1 / 2,
                    "{items:?} {benefit:?} {strict:?}"
                );
            }
            for (at, off) in &warn.lines {
                past += (off - (items[*at].1 / 2 - (items[*at].1 - items[*at].0)).max(0)).max(0);
            }

            assert!(
                warn.over == past || (warn.over == 0 && past <= count),
                "{items:?} {benefit:?} {warn:?} {past}"
            );
        }
    }
}
