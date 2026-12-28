//! Phép tính, không database: từng loại khuyến mại với con số tính tay, và các tính chất phải đúng với MỌI giỏ, mọi bộ chương trình (sinh ngẫu nhiên, hạt giống cố định).

use std::collections::BTreeSet;

use autoxide_kernel::currency::Currency;
use modules_money::{RuleBook, TaxTreatment};
use uuid::Uuid;

use crate::engine::{
    Basket, Benefit, CountBy, Cut, Item, Lowered, Reason, Rule, Step, Tier, TierPrice, goods,
    needs, shipping,
};

fn key(number: u128) -> Uuid {
    Uuid::from_u128(number)
}

/// Hàng số `number`: biến thể `number`, sản phẩm `100 + number`, `count` cái, cả dòng `amount` đồng.
fn item(number: u128, count: i64, amount: i64) -> Item {
    Item {
        variant_id: key(number),
        product_id: key(100 + number),
        quantity: count,
        amount,
        normal: amount,
        market: None,
        cost: None,
        from_price_list: false,
        tax: TaxTreatment::NotSubject,
        tags: BTreeSet::from([key(number), key(100 + number)]),
        inside: BTreeSet::new(),
        promotable: true,
    }
}

fn basket(items: Vec<Item>) -> Basket {
    let day = autoxide_kernel::time::Date::parse_from_str("2026-08-20", "%Y-%m-%d").unwrap();
    let policy = RuleBook::vietnam().unwrap().policy_on(day).unwrap();
    Basket::new(Currency::VND, policy, items)
}

fn rule(number: u128, benefit: Benefit) -> Rule {
    Rule {
        id: key(1000 + number),
        title: format!("Khuyến mại {number}"),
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
        legal_cap: None,
        cut_cap: None,
        cost_cap: None,
        enforce: true,
        closed: None,
    }
}

fn on(rule: Rule, targets: &[u128]) -> Rule {
    Rule { include: targets.iter().map(|one| key(*one)).collect(), ..rule }
}

/// Kết quả của từng chương trình, theo thứ tự đưa vào.
fn results(basket: &Basket, rules: &[Rule]) -> Vec<Result<Cut, Reason>> {
    let mut steps = goods(basket, rules).unwrap();
    steps.sort_by_key(|step| step.rule);
    steps.into_iter().map(|step| step.result).collect()
}

/// (số tiền, các dòng) của khoản duy nhất.
fn only(basket: &Basket, rule: &Rule) -> Result<(i64, Vec<(usize, i64)>), Reason> {
    let mut all = results(basket, std::slice::from_ref(rule));
    all.remove(0).map(|cut| (cut.amount, cut.lines))
}

#[test]
fn phan_tram_tren_tong_roi_chia_theo_so_du_lon_nhat() {
    // 10% của 100.005 là 10.000,5 → 10.001 (nửa thì lên); từng dòng: 3.333,5 · 3.333,5 · 3.333,5.
    let three = basket(vec![item(1, 1, 33_335), item(2, 1, 33_335), item(3, 1, 33_335)]);
    let (amount, lines) = only(&three, &rule(1, Benefit::Percent(1_000))).unwrap();
    assert_eq!((amount, lines.iter().map(|one| one.1).sum::<i64>()), (10_001, 10_001));
    assert!(lines.iter().all(|(_, off)| [3_333, 3_334].contains(off)), "{lines:?}");
    // Trần của chương trình chia lại theo tỉ lệ.
    let capped = Rule { cap: Some(1_000), ..rule(1, Benefit::Percent(1_000)) };
    let cut = results(&three, &[capped]).remove(0).unwrap();
    assert_eq!((cut.amount, cut.lowered, cut.base), (1_000, vec![Lowered::Program], 100_005));
}

#[test]
fn so_tien_mot_lan_va_moi_mon() {
    let two = basket(vec![item(1, 2, 200_000), item(2, 1, 100_000)]);
    let of = |benefit| only(&two, &rule(1, benefit));
    assert_eq!(of(Benefit::Amount(30_000)), Ok((30_000, vec![(0, 20_000), (1, 10_000)])));
    // Không bao giờ quá tiền hàng.
    assert_eq!(of(Benefit::Amount(900_000)), Ok((300_000, vec![(0, 200_000), (1, 100_000)])));
    assert_eq!(of(Benefit::AmountEach(15_000)), Ok((45_000, vec![(0, 30_000), (1, 15_000)])));
    assert_eq!(of(Benefit::AmountEach(999_000)), Ok((300_000, vec![(0, 200_000), (1, 100_000)])));
    // Chỉ nhắm một dòng.
    let one = on(rule(1, Benefit::AmountEach(15_000)), &[2]);
    assert_eq!(only(&two, &one), Ok((15_000, vec![(1, 15_000)])));
}

#[test]
fn mua_x_tang_y() {
    let gift = |buy, get, percent| Benefit::BuyGet { buy, get, percent, max_sets: None };
    // 3 cái 100.000 và 2 cái 40.000: mua 2 tặng 1 → một bộ, món rẻ nhất (40.000) được tặng, chia trên cả bộ 240.000; cái thứ ba của hàng 1 không thuộc bộ.
    let mixed = basket(vec![item(1, 3, 300_000), item(2, 2, 80_000)]);
    let (amount, lines) = only(&mixed, &rule(1, gift(2, 1, 10_000))).unwrap();
    assert_eq!((amount, lines), (40_000, vec![(0, 33_333), (1, 6_667)]));
    // Thiếu một món thì chưa có gì.
    let two = basket(vec![item(1, 2, 200_000)]);
    assert_eq!(only(&two, &rule(1, gift(2, 1, 10_000))), Err(Reason::BuyMore));
    // Món thứ hai nửa giá.
    assert_eq!(only(&two, &rule(1, gift(1, 1, 5_000))), Ok((50_000, vec![(0, 50_000)])));
    // Trần số bộ.
    let many = basket(vec![item(1, 9, 900_000)]);
    let most = |max| Benefit::BuyGet { buy: 2, get: 1, percent: 10_000, max_sets: max };
    assert_eq!(only(&many, &rule(1, most(None))).unwrap().0, 300_000);
    assert_eq!(only(&many, &rule(1, most(Some(1)))).unwrap().0, 100_000);
    // Quà là món khác: phải có trong giỏ; món quà không tính là hàng phải mua.
    let other = Rule { gifts: BTreeSet::from([key(2)]), ..on(rule(1, gift(2, 1, 10_000)), &[1]) };
    assert_eq!(only(&two, &other), Err(Reason::GiftMissing));
    let with = basket(vec![item(1, 2, 200_000), item(2, 3, 90_000)]);
    let (amount, lines) = only(&with, &other).unwrap();
    assert_eq!((amount, lines), (30_000, vec![(0, 26_087), (1, 3_913)]));
    let only_gifts = basket(vec![item(2, 5, 150_000)]);
    assert_eq!(only(&only_gifts, &other), Err(Reason::NoGoods));
}

#[test]
fn gia_theo_bac() {
    let steps = vec![
        Tier { from: 3, price: TierPrice::Percent(1_000) },
        Tier { from: 5, price: TierPrice::Each(80_000) },
    ];
    let tiers = |by| rule(1, Benefit::Tiers { by, steps: steps.clone() });
    let of =
        |count: i64| only(&basket(vec![item(1, count, count * 100_000)]), &tiers(CountBy::Variant));
    assert_eq!(of(2), Err(Reason::BuyMore));
    assert_eq!(of(3).unwrap().0, 30_000);
    assert_eq!(of(4).unwrap().0, 40_000);
    assert_eq!(of(5).unwrap().0, 100_000);
    // Hai biến thể, mỗi thứ 2 cái: đếm riêng thì chưa tới bậc, đếm chung thì tới.
    let mut twin = item(2, 2, 200_000);
    twin.product_id = key(101);
    let two = basket(vec![item(1, 2, 200_000), twin]);
    assert_eq!(only(&two, &tiers(CountBy::Variant)), Err(Reason::BuyMore));
    assert_eq!(only(&two, &tiers(CountBy::Product)).unwrap().0, 40_000);
    assert_eq!(only(&two, &tiers(CountBy::All)).unwrap().0, 40_000);
    // Giá bậc cao hơn giá đang bán: không tăng giá ai.
    let cheap = basket(vec![item(1, 5, 5 * 70_000)]);
    assert_eq!(only(&cheap, &tiers(CountBy::Variant)), Err(Reason::NothingLeft));
}

#[test]
fn dieu_kien() {
    let two = basket(vec![item(1, 2, 200_000), item(2, 1, 100_000)]);
    let ten = || rule(1, Benefit::Percent(1_000));
    let of = |rule: Rule| needs(&two, &rule).unwrap();
    assert_eq!(of(ten()), None);
    assert_eq!(of(on(ten(), &[9])), Some(Reason::NoGoods));
    assert_eq!(
        of(Rule { exclude: BTreeSet::from([key(1), key(2)]), ..ten() }),
        Some(Reason::NoGoods)
    );
    // Giá trị đơn tối thiểu tính trên hàng ĐƯỢC áp dụng.
    assert_eq!(of(Rule { min_amount: 300_000, ..ten() }), None);
    assert_eq!(of(Rule { min_amount: 200_001, ..on(ten(), &[1]) }), Some(Reason::BelowMinimum));
    assert_eq!(of(Rule { min_quantity: 4, ..ten() }), Some(Reason::BuyMore));
    assert_eq!(of(Rule { closed: Some(Reason::SignIn), ..ten() }), Some(Reason::SignIn));
    // Hàng luật cấm và hàng giá sỉ.
    let mut wine = item(1, 1, 500_000);
    wine.promotable = false;
    let mut wholesale = item(2, 1, 400_000);
    wholesale.from_price_list = true;
    let odd = basket(vec![wine, wholesale]);
    assert_eq!(only(&odd, &ten()), Err(Reason::NoGoods));
    let also = Rule { with_price_lists: true, ..on(ten(), &[1, 2]) };
    assert_eq!(only(&odd, &also), Ok((40_000, vec![(1, 40_000)])));
}

#[test]
fn thu_tu_ap_va_so_con_lai() {
    // Dòng trước, cả đơn sau: 10% của dòng 1 (100.000) = 10.000; 10% của 190.000 còn lại = 19.000.
    let two = basket(vec![item(1, 1, 100_000), item(2, 1, 100_000)]);
    let whole = Rule { priority: 0, ..rule(1, Benefit::Percent(1_000)) };
    let line = Rule { priority: 9_000, ..on(rule(2, Benefit::Percent(1_000)), &[1]) };
    let all = results(&two, &[whole.clone(), line.clone()]);
    let amounts: Vec<i64> = all.iter().map(|one| one.as_ref().unwrap().amount).collect();
    assert_eq!(amounts, [19_000, 10_000]);
    let steps = goods(&two, &[whole, line]).unwrap();
    assert_eq!(steps.iter().map(|step| step.rule).collect::<Vec<_>>(), [1, 0]);
    // Cùng bậc: `priority` nhỏ trước.
    let first = Rule { priority: 1, ..rule(3, Benefit::Amount(150_000)) };
    let then = Rule { priority: 2, ..rule(4, Benefit::Percent(5_000)) };
    let all = results(&two, &[then, first]);
    assert_eq!(all[1].as_ref().unwrap().amount, 150_000);
    assert_eq!(all[0].as_ref().unwrap().amount, 25_000);
}

#[test]
fn loai_tru_nhau() {
    let one = basket(vec![item(1, 1, 100_000)]);
    let taken = |rules: &[Rule]| {
        let all = results(&one, rules);
        all.into_iter().map(|one| one.map(|cut| cut.amount)).collect::<Vec<_>>()
    };
    let ten = |number, off| rule(number, Benefit::Amount(off));
    let lost = Err(Reason::NotCombined);
    let grouped = |number, off| Rule { group: Some("mua-he".to_owned()), ..ten(number, off) };
    assert_eq!(
        taken(&[grouped(1, 5_000), grouped(2, 9_000), ten(3, 1_000)]),
        [lost, Ok(9_000), Ok(1_000)]
    );
    // Bằng nhau thì chương trình lập trước.
    assert_eq!(taken(&[grouped(1, 9_000), grouped(2, 9_000)]), [Ok(9_000), lost]);
    // Không dùng chung: so với cả bộ còn lại, bên nào lợi hơn.
    let alone = |number, off| Rule { exclusive: true, ..ten(number, off) };
    assert_eq!(
        taken(&[alone(1, 9_000), ten(2, 5_000), ten(3, 5_000)]),
        [lost, Ok(5_000), Ok(5_000)]
    );
    assert_eq!(taken(&[alone(1, 11_000), ten(2, 5_000), ten(3, 5_000)]), [Ok(11_000), lost, lost]);
    assert_eq!(taken(&[alone(1, 9_000), alone(2, 12_000)]), [lost, Ok(12_000)]);
    // Số mã: giữ những mã lợi nhất; chương trình tự áp dụng không tính.
    let coded = |number, off| Rule { code: Some(format!("M{number}")), ..ten(number, off) };
    let mut few = basket(vec![item(1, 1, 100_000)]);
    few.max_codes = 1;
    let all = results(&few, &[coded(1, 3_000), coded(2, 8_000), ten(3, 1_000)]);
    let all: Vec<_> = all.into_iter().map(|one| one.map(|cut| cut.amount)).collect();
    assert_eq!(all, [lost, Ok(8_000), Ok(1_000)]);
}

#[test]
fn tran_cua_don_va_ngan_sach() {
    let mut one = basket(vec![item(1, 1, 100_000)]);
    one.order_cap = Some(1_500);
    let rules = [
        rule(1, Benefit::Amount(10_000)),
        rule(2, Benefit::Amount(10_000)),
        rule(3, Benefit::Amount(1)),
    ];
    let all = results(&one, &rules);
    assert_eq!(all[0].as_ref().unwrap().amount, 10_000);
    let second = all[1].as_ref().unwrap();
    assert_eq!((second.amount, second.lowered.as_slice()), (5_000, &[Lowered::Order][..]));
    assert_eq!(all[2], Err(Reason::NothingLeft));
    let poor = Rule { budget_left: Some(9_999), ..rule(1, Benefit::Amount(10_000)) };
    assert_eq!(only(&basket(vec![item(1, 1, 100_000)]), &poor), Err(Reason::UsedUp));
}

/// Hạn mức của luật: mọi khoản giảm giá trên một dòng cộng lại, kể cả đợt giảm sẵn có của `catalog`, không quá 50% giá ngay trước khuyến mại.
#[test]
fn tran_cua_luat() {
    let legal = |rule: Rule| Rule { legal_cap: Some(5_000), cut_cap: Some(5_000), ..rule };
    let one = basket(vec![item(1, 1, 100_001)]);
    let cut = results(&one, &[legal(rule(1, Benefit::Percent(7_000)))]).remove(0).unwrap();
    assert_eq!(
        (cut.amount, cut.lowered.as_slice()),
        (50_000, &[Lowered::Law][..]),
        "làm tròn xuống"
    );
    // Hàng đang giảm sẵn từ 200.000 còn 120.000: chỉ còn 20.000 được bớt.
    let mut sale = item(1, 1, 120_000);
    sale.normal = 200_000;
    let sale = basket(vec![sale]);
    let two = [legal(rule(1, Benefit::Amount(15_000))), legal(rule(2, Benefit::Amount(15_000)))];
    let all = results(&sale, &two);
    assert_eq!([&all[0], &all[1]].map(|one| one.as_ref().unwrap().amount), [15_000, 5_000]);
    // Chỉ cảnh báo: không hạ, nhưng nói vượt bao nhiêu.
    let warn = Rule { enforce: false, ..legal(rule(1, Benefit::Amount(30_000))) };
    let cut = results(&sale, &[warn]).remove(0).unwrap();
    assert_eq!((cut.amount, cut.over, cut.lowered.len()), (30_000, 10_000, 0));
    // Quà: không quá 50% hàng phải MUA. Mua 1 tặng 1 cùng giá: quà 100.000 trên 100.000 hàng mua → chỉ 50.000.
    let pair = basket(vec![item(1, 2, 200_000)]);
    let gift =
        |buy| legal(rule(1, Benefit::BuyGet { buy, get: 1, percent: 10_000, max_sets: None }));
    let cut = results(&pair, &[gift(1)]).remove(0).unwrap();
    assert_eq!((cut.amount, cut.lowered.as_slice()), (50_000, &[Lowered::Law][..]));
    let three = basket(vec![item(1, 3, 300_000)]);
    let cut = results(&three, &[gift(2)]).remove(0).unwrap();
    assert_eq!((cut.amount, cut.lowered.len()), (100_000, 0), "mua 2 tặng 1 vừa đúng 50%");
}

#[test]
fn phi_giao() {
    let one = basket(vec![item(1, 1, 100_000)]);
    let free = || rule(1, Benefit::ShippingPercent(10_000));
    let of = |rules: &[Rule], fee| -> Vec<Result<i64, Reason>> {
        let taken = goods(&one, rules).unwrap();
        let mut steps: Vec<Step> = shipping(&one, rules, &taken, fee).unwrap();
        steps.sort_by_key(|step| step.rule);
        steps.into_iter().map(|step| step.result.map(|cut| cut.amount)).collect()
    };
    assert_eq!(of(&[free()], 30_000), [Ok(30_000)]);
    assert_eq!(of(&[free()], 0), [Err(Reason::NoDeliveryFee)]);
    let some = || rule(2, Benefit::ShippingAmount(20_000));
    assert_eq!(of(&[some(), free()], 30_000), [Err(Reason::NotCombined), Ok(30_000)]);
    assert_eq!(
        of(&[some(), free()], 15_000),
        [Err(Reason::NotCombined), Ok(15_000)],
        "bằng nhau thì chương trình lập trước"
    );
    let capped = Rule { cap: Some(10_000), ..free() };
    assert_eq!(of(&[capped], 30_000), [Ok(10_000)]);
    // Dịch vụ tặng kèm: không quá 50% hàng được khuyến mại.
    let legal = Rule { legal_cap: Some(5_000), cut_cap: Some(5_000), ..free() };
    assert_eq!(of(&[legal], 80_000), [Ok(50_000)]);
    // "Không dùng chung" chỉ giữa các khoản trên tiền hàng: bớt 1.000 đ không được làm người mua mất 30.000 đ phí giao.
    let goods_rule = Rule { exclusive: true, ..rule(3, Benefit::Amount(1_000)) };
    assert_eq!(of(&[free(), goods_rule], 30_000), [Ok(30_000)]);
}

/// Hạn mức quà tính trên một đơn vị hàng: hai chương trình quà, hay quà cộng miễn phí giao, trên CÙNG hàng thì cộng lại mà so; trên hàng khác nhau thì không dính nhau.
#[test]
fn qua_cua_nhieu_chuong_trinh_cong_lai() {
    let gift = |number, buy, targets: &[u128]| {
        let benefit = Benefit::BuyGet { buy, get: 1, percent: 10_000, max_sets: Some(1) };
        on(Rule { legal_cap: Some(5_000), cut_cap: Some(5_000), ..rule(number, benefit) }, targets)
    };
    let cart = basket(vec![item(1, 3, 300_000), item(2, 3, 300_000)]);
    // Trên hàng 1: phải mua 200.000, quà đầu 100.000 đã đủ 50%. Hàng 2 thì còn nguyên.
    let rules = [gift(1, 2, &[1]), gift(2, 2, &[1]), gift(3, 2, &[2])];
    let all = results(&cart, &rules);
    assert_eq!(all[0].as_ref().unwrap().amount, 100_000);
    // Một món đã được tặng nên chỉ còn hai món mua: không đủ một bộ nữa. Chính nó thì dùng được, nên lý do là thua khoản khác.
    assert_eq!(all[1], Err(Reason::NotCombined));
    assert_eq!(all[2].as_ref().unwrap().amount, 100_000);
    let free = Rule {
        legal_cap: Some(5_000),
        cut_cap: Some(5_000),
        ..rule(9, Benefit::ShippingPercent(10_000))
    };
    let fee = |rules: &[Rule], fee| {
        let steps = goods(&cart, rules).unwrap();
        let mut on_fee = shipping(&cart, rules, &steps, fee).unwrap();
        on_fee.remove(0).result.map(|cut| cut.amount)
    };
    // 600.000 tiền hàng cho 300.000 quà. Đã tặng một món 100.000 thì chỉ còn 500.000 hàng MUA: 250.000 quà, trừ 100.000 đã tặng.
    assert_eq!(fee(std::slice::from_ref(&free), 400_000), Ok(300_000));
    assert_eq!(fee(&[free, gift(1, 2, &[1])], 400_000), Ok(150_000));
}

/// Hạn mức quà là trên các món phải mua để có quà: mua thêm một cái không làm quà bằng cả giá món mua thành đúng luật.
#[test]
fn qua_tinh_tren_mon_phai_mua() {
    let one = |buy, max_sets| {
        let benefit = Benefit::BuyGet { buy, get: 1, percent: 10_000, max_sets };
        let rule =
            Rule { legal_cap: Some(5_000), cut_cap: Some(5_000), ..on(rule(1, benefit), &[1]) };
        Rule { gifts: BTreeSet::from([key(2)]), ..rule }
    };
    for bought in [1, 2, 5] {
        let cart = basket(vec![item(1, bought, bought * 100_000), item(2, 1, 100_000)]);
        assert_eq!(only(&cart, &one(1, Some(1))).unwrap().0, 50_000, "mua {bought}");
        if bought > 1 {
            assert_eq!(
                only(&cart, &one(2, Some(1))).unwrap().0,
                100_000,
                "mua 2, quà vừa đúng 50%"
            );
        }
    }
    // Giá lẻ: ba món 33.335, mua 2 tặng 1 vừa đúng 50%, không hụt một đồng vì làm tròn.
    let three = basket(vec![item(1, 1, 33_335), item(2, 1, 33_335), item(3, 1, 33_335)]);
    let benefit = Benefit::BuyGet { buy: 2, get: 1, percent: 10_000, max_sets: None };
    let cut = results(
        &three,
        &[Rule { legal_cap: Some(5_000), cut_cap: Some(5_000), ..rule(1, benefit) }],
    )
    .remove(0);
    let cut = cut.unwrap();
    assert_eq!((cut.amount, cut.lowered.len()), (33_335, 0));
}

/// "Mua A, giảm 90% cho B" vẫn thu tiền của B: là giảm giá của B, nên B không được dưới nửa giá, và cộng chung với khoản giảm khác trên B.
#[test]
fn mua_kem_giam_gia_la_giam_gia() {
    let legal = |rule: Rule| Rule { legal_cap: Some(5_000), cut_cap: Some(5_000), ..rule };
    let with = |percent| {
        let benefit = Benefit::BuyGet { buy: 1, get: 1, percent, max_sets: None };
        legal(Rule { gifts: BTreeSet::from([key(2)]), ..on(rule(1, benefit), &[1]) })
    };
    let cart = basket(vec![item(1, 1, 1_000_000), item(2, 1, 100_000)]);
    let cut = results(&cart, &[with(9_000)]).remove(0).unwrap();
    assert_eq!((cut.amount, cut.own, cut.lowered), (50_000, vec![(1, 50_000)], vec![Lowered::Law]));
    // Tặng hẳn B thì là quà, tính trên A.
    let cut = results(&cart, &[with(10_000)]).remove(0).unwrap();
    assert_eq!(
        (cut.amount, cut.own, cut.charged, cut.given),
        (100_000, vec![(1, 100_000)], vec![(0, 100_000)], vec![(1, 1)])
    );
    // B đã nửa giá thì mã giảm riêng B không còn gì; mã giảm A thì còn.
    let on_b = legal(on(rule(2, Benefit::Amount(30_000)), &[2]));
    let on_a = legal(on(rule(3, Benefit::Amount(30_000)), &[1]));
    let all = results(&cart, &[with(5_000), on_b, on_a]);
    assert_eq!(
        all.iter().map(|one| one.as_ref().map(|cut| cut.amount)).collect::<Vec<_>>(),
        [Ok(50_000), Err(&Reason::NothingLeft), Ok(30_000)]
    );
    // Giảm 50% cộng "món thứ hai nửa giá": thứ tự nào cũng dừng ở 50%.
    let two = basket(vec![item(1, 2, 200_000)]);
    let second = |priority| {
        let benefit = Benefit::BuyGet { buy: 1, get: 1, percent: 5_000, max_sets: None };
        legal(Rule { priority, include: BTreeSet::from([key(1)]), ..rule(1, benefit) })
    };
    let half = legal(Rule { priority: 5, ..on(rule(2, Benefit::Percent(5_000)), &[1]) });
    for priority in [1, 9] {
        let steps = goods(&two, &[second(priority), half.clone()]).unwrap();
        let all: i64 =
            steps.iter().filter_map(|step| Some(step.result.as_ref().ok()?.amount)).sum();
        assert_eq!(all, 100_000, "{steps:#?}");
    }
}

/// Quà chia tiền xuống dòng món tặng: tiền còn ở dòng đó là của hàng phải mua, nên không giảm tiếp trên nó được khi hàng phải mua đã ở nửa giá.
#[test]
fn giam_sau_khi_tang_khong_vuot_han_muc() {
    let mut half_price = item(1, 1, 500_000);
    half_price.normal = 1_000_000;
    let cart = basket(vec![half_price, item(2, 1, 100_000)]);
    let legal = |rule: Rule| Rule { legal_cap: Some(5_000), cut_cap: Some(5_000), ..rule };
    let benefit = Benefit::BuyGet { buy: 1, get: 1, percent: 10_000, max_sets: None };
    let gift = legal(Rule { gifts: BTreeSet::from([key(2)]), ..on(rule(1, benefit), &[1]) });
    let coupon = legal(rule(2, Benefit::Percent(1_000)));
    let all = results(&cart, &[gift, coupon]);
    assert_eq!(all[0].as_ref().unwrap().amount, 100_000);
    assert_eq!(all[1], Err(Reason::NothingLeft), "món giá 1.000.000 đang ở đúng 500.000");
}

/// Các ca từng tính sai khi tiền của quà nằm lẫn ở dòng của món khác. Mỗi ca: chỉ món được tặng, và món phải mua để có nó, mới liên quan tới quà.
#[test]
fn qua_khong_dung_toi_hang_ngoai_bo() {
    let legal = |rule: Rule| Rule { legal_cap: Some(5_000), cut_cap: Some(5_000), ..rule };
    let free = |number, buy, max_sets| {
        rule(number, Benefit::BuyGet { buy, get: 1, percent: 10_000, max_sets })
    };
    let gives = |rule: Rule, gifts: &[u128]| {
        legal(Rule { gifts: gifts.iter().map(|one| key(*one)).collect(), ..rule })
    };
    let sale = |number, count, amount, normal| Item { normal, ..item(number, count, amount) };
    let off = |cart: &Basket, rules: &[Rule]| -> Vec<Result<i64, Reason>> {
        results(cart, rules).into_iter().map(|one| one.map(|cut| cut.amount)).collect()
    };
    let half = |number| legal(Rule { priority: 200, ..rule(number, Benefit::Percent(5_000)) });

    // Áo ×2, tất, và đồng hồ đang nửa giá. Mua 2 áo tặng 1 phụ kiện: tất được tặng, đồng hồ vẫn ở đúng nửa giá.
    let cart = basket(vec![item(1, 2, 200_000), item(2, 1, 20_000), sale(3, 1, 100_000, 200_000)]);
    let gift = gives(on(free(1, 2, None), &[1]), &[2, 3]);
    let all = results(&cart, &[gift.clone(), half(2)]);
    let (gift_cut, half_cut) = (all[0].as_ref().unwrap(), all[1].as_ref().unwrap());
    assert_eq!((gift_cut.amount, half_cut.amount), (20_000, 100_000));
    assert!(gift_cut.lines.iter().chain(&half_cut.lines).all(|one| one.0 != 2), "{all:#?}");

    // B ×3 đang nửa giá, tặng một: hai cái kia vẫn không giảm thêm được.
    let cart = basket(vec![item(1, 1, 200_000), sale(2, 3, 300_000, 600_000)]);
    let gift = gives(on(free(1, 1, None), &[1]), &[2]);
    assert_eq!(off(&cart, &[gift, half(2)]), [Ok(100_000), Ok(100_000)]);

    // Hai món nhỏ đang nửa giá không làm mất khoản 10% trên sáu món lớn.
    let six = item(1, 6, 6_000_000);
    let ten = legal(rule(1, Benefit::Percent(1_000)));
    assert_eq!(off(&basket(vec![six.clone()]), std::slice::from_ref(&ten)), [Ok(600_000)]);
    let cart = basket(vec![six, sale(2, 1, 10_000, 20_000), sale(3, 1, 9_000, 18_000)]);
    let two = legal(free(2, 2, Some(1)));
    let three = legal(free(3, 3, Some(1)));
    assert_eq!(off(&cart, &[ten, two, three]), [Ok(600_000), Ok(9_000), Ok(10_000)]);

    // Hai chương trình quà: món đã tặng không phải hàng mua, nên quà thứ hai không còn hạn mức.
    let cart = basket(vec![item(1, 4, 400_000), item(2, 2, 200_000), item(3, 1, 100_000)]);
    let pair = legal(on(free(1, 2, None), &[1, 2]));
    let second = gives(on(free(2, 2, None), &[2]), &[3]);
    let all = off(&cart, &[pair, second]);
    let given: i64 = all.iter().filter_map(|one| one.ok()).sum();
    assert_eq!(given, 200_000, "bốn món phải trả tiền, 400.000: {all:?}");

    // Miễn phí giao: món đã tặng không phải hàng mua.
    let cart = basket(vec![item(1, 3, 120_000)]);
    let rules = [legal(free(1, 2, None)), legal(rule(2, Benefit::ShippingPercent(10_000)))];
    let steps = goods(&cart, &rules).unwrap();
    let fee = shipping(&cart, &rules, &steps, 30_000).unwrap();
    assert_eq!(fee[0].result, Err(Reason::NothingLeft), "mua 80.000 đã được tặng 40.000");
}

/// Hạn mức 100% (đợt khuyến mại tập trung): "món thứ hai nửa giá" rồi giảm một số tiền lớn thì trừ đúng số đã nói, không dòng nào âm.
#[test]
fn han_muc_mot_tram_phan_tram() {
    let national = |rule: Rule| Rule { legal_cap: Some(10_000), cut_cap: Some(10_000), ..rule };
    let cart = basket(vec![item(1, 1, 100_000), item(2, 1, 80_000)]);
    let second = Benefit::BuyGet { buy: 1, get: 1, percent: 5_000, max_sets: None };
    let rules = [
        national(rule(1, second)),
        national(rule(2, Benefit::Amount(130_000))),
        national(rule(3, Benefit::Percent(500))),
    ];
    let all = results(&cart, &rules);
    let amounts: Vec<i64> = all.iter().map(|one| one.as_ref().unwrap().amount).collect();
    assert_eq!(amounts, [40_000, 130_000, 500]);
    let mut left = [100_000, 80_000];
    for (at, off) in all.iter().flat_map(|one| &one.as_ref().unwrap().lines) {
        left[*at] -= off;
    }
    assert!(left.iter().all(|one| *one >= 0) && left.iter().sum::<i64>() == 9_500, "{left:?}");
}

/// Giảm một số tiền: phần mà một dòng đã chạm hạn mức không nhận được thì dồn sang dòng còn chỗ.
#[test]
fn phan_bi_cat_don_sang_dong_con_cho() {
    let mut sale = item(1, 1, 100_000);
    sale.normal = 200_000;
    let two = basket(vec![sale, item(2, 1, 100_000)]);
    let off = |benefit| Rule { legal_cap: Some(5_000), cut_cap: Some(5_000), ..rule(1, benefit) };
    let cut = results(&two, &[off(Benefit::Amount(40_000))]).remove(0).unwrap();
    assert_eq!((cut.lines, cut.lowered.len()), (vec![(1, 40_000)], 0));
    let cut = results(&two, &[off(Benefit::Amount(70_000))]).remove(0).unwrap();
    assert_eq!((cut.lines, cut.lowered), (vec![(1, 50_000)], vec![Lowered::Law]));
    // Phần trăm thì dòng 2 đã được đúng phần của nó.
    let cut = results(&two, &[off(Benefit::Percent(2_000))]).remove(0).unwrap();
    assert_eq!(cut.lines, vec![(1, 20_000)]);
}

/// Mức khai lớn vô lý chỉ là "cả dòng", không làm hỏng phép tính của cả giỏ.
#[test]
fn muc_giam_lon_vo_ly() {
    let one = basket(vec![item(1, 100_000, 100_000)]);
    let each = rule(1, Benefit::AmountEach(crate::sums::AMOUNT_MAX));
    assert_eq!(only(&one, &each), Ok((100_000, vec![(0, 100_000)])));
    let steps = vec![Tier { from: 1, price: TierPrice::Each(crate::sums::AMOUNT_MAX) }];
    let tiers = rule(1, Benefit::Tiers { by: CountBy::All, steps });
    assert_eq!(only(&one, &tiers), Err(Reason::NothingLeft));
}

/// Khoản thắng rồi chính nó bị loại ở bước sau không được kéo theo khoản nó đã thắng.
#[test]
fn chon_bo_loi_nhat() {
    let one = basket(vec![item(1, 1, 100_000)]);
    let ten = |number, off| rule(number, Benefit::Amount(off));
    let grouped = |number, off| Rule { group: Some("g".to_owned()), ..ten(number, off) };
    let coded = |rule: Rule| Rule { code: Some(format!("M{}", rule.id.as_u128())), ..rule };
    let off = |cart: &Basket, rules: &[Rule]| -> i64 {
        results(cart, rules).iter().filter_map(|one| Some(one.as_ref().ok()?.amount)).sum()
    };
    let alone = Rule { exclusive: true, ..grouped(3, 9_000) };
    assert_eq!(off(&one, &[grouped(1, 8_000), ten(2, 5_000), alone]), 13_000);
    let mut few = one.clone();
    few.max_codes = 1;
    let codes = [grouped(1, 12_000), coded(grouped(2, 10_000)), coded(ten(3, 9_000))];
    assert_eq!(off(&few, &codes), 21_000);
    let two = basket(vec![item(1, 1, 60_000), item(2, 1, 100_000)]);
    let legal = |rule: Rule| Rule { legal_cap: Some(5_000), cut_cap: Some(5_000), ..rule };
    let first = legal(Rule { priority: 1, ..on(rule(1, Benefit::Percent(5_000)), &[1]) });
    let (a, b) = (legal(on(grouped(2, 30_000), &[1])), legal(on(grouped(3, 29_000), &[2])));
    assert_eq!(off(&two, &[first, a, b]), 59_000);
}

/// Số ngẫu nhiên của test: cùng hạt giống thì cùng dãy, nên một lần đỏ thì lặp lại được.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        // xorshift64*: đủ ngẫu nhiên cho test, không cần thư viện.
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % sides
    }

    fn between(&mut self, low: i64, high: i64) -> i64 {
        low + i64::try_from(self.roll(u64::try_from(high - low + 1).unwrap())).unwrap()
    }

    fn one_in(&mut self, sides: u64) -> bool {
        self.roll(sides) == 0
    }
}

fn random_item(dice: &mut Dice, number: u128) -> Item {
    let count = dice.between(1, 7);
    let mut one = item(number, count, dice.between(0, 400_000) * count);
    one.normal = if dice.one_in(4) { one.amount + dice.between(0, 300_000) } else { one.amount };
    one.product_id = key(100 + number / 2);
    one.tags = BTreeSet::from([key(number), one.product_id, key(200 + number % 3)]);
    one.from_price_list = dice.one_in(6);
    one.promotable = !dice.one_in(8);
    one
}

fn random_rule(dice: &mut Dice, number: u128) -> Rule {
    let share = |dice: &mut Dice| i32::try_from(dice.between(1, 10_000)).unwrap();
    let benefit = match dice.roll(6) {
        0 | 1 => Benefit::Percent(share(dice)),
        2 => Benefit::Amount(dice.between(1, 500_000)),
        3 => Benefit::AmountEach(dice.between(1, 200_000)),
        4 => Benefit::BuyGet {
            buy: dice.between(1, 3),
            get: dice.between(1, 2),
            // Một nửa là tặng hẳn: luật tính nó khác hẳn giảm giá.
            percent: if dice.one_in(2) { 10_000 } else { share(dice) },
            max_sets: dice.one_in(3).then_some(1),
        },
        _ => Benefit::Tiers {
            by: [CountBy::Variant, CountBy::Product, CountBy::All]
                [usize::try_from(dice.roll(3)).unwrap()],
            steps: vec![
                Tier { from: 2, price: TierPrice::Percent(share(dice)) },
                Tier { from: 5, price: TierPrice::Each(dice.between(0, 300_000)) },
            ],
        },
    };
    let gives = matches!(benefit, Benefit::BuyGet { .. });
    let cap =
        [Some(5_000), Some(5_000), Some(10_000), None][usize::try_from(dice.roll(4)).unwrap()];
    let tag = |dice: &mut Dice| BTreeSet::from([key(200 + u128::from(dice.roll(3)))]);
    Rule {
        cap: dice.one_in(4).then(|| dice.between(1, 200_000)),
        include: if dice.one_in(2) { tag(dice) } else { BTreeSet::new() },
        exclude: if dice.one_in(5) { tag(dice) } else { BTreeSet::new() },
        gifts: if gives && dice.one_in(2) { tag(dice) } else { BTreeSet::new() },
        min_amount: if dice.one_in(4) { dice.between(0, 1_000_000) } else { 0 },
        priority: i32::try_from(dice.between(0, 3)).unwrap(),
        exclusive: dice.one_in(6),
        group: dice.one_in(3).then(|| format!("nhom-{}", dice.roll(2))),
        with_price_lists: dice.one_in(2),
        code: dice.one_in(3).then(|| format!("MA{number}")),
        budget_left: dice.one_in(6).then(|| dice.between(0, 300_000)),
        // Thường 50%; đợt khuyến mại tập trung 100%; thực phẩm tươi sống thì không có trần.
        legal_cap: cap,
        cut_cap: cap,
        cost_cap: None,
        enforce: !dice.one_in(5),
        ..rule(number, benefit)
    }
}

/// Với mọi giỏ và mọi bộ chương trình.
#[test]
fn tinh_chat_dung_voi_moi_gio() {
    let mut dice = Dice(0x1234_5678_9abc_def1);
    let (mut applied, mut worse, mut compared, mut given_away) = (0, 0, 0, 0);
    for round in 0..4_000 {
        let items: Vec<Item> =
            (0..dice.between(1, 6)).map(|n| random_item(&mut dice, 1 + n as u128)).collect();
        let rules: Vec<Rule> =
            (0..dice.between(1, 6)).map(|n| random_rule(&mut dice, 1 + n as u128)).collect();
        let mut cart = basket(items.clone());
        cart.order_cap = dice.one_in(4).then(|| i32::try_from(dice.between(1, 10_000)).unwrap());
        cart.max_codes = usize::try_from(dice.between(0, 3)).unwrap();
        let steps = goods(&cart, &rules).unwrap();
        let place = || format!("vòng {round}\n{cart:#?}\n{rules:#?}\n{steps:#?}");
        // Mỗi chương trình có đúng một câu trả lời.
        let mut seen: Vec<usize> = steps.iter().map(|step| step.rule).collect();
        seen.sort_unstable();
        assert_eq!(seen, (0..rules.len()).collect::<Vec<_>>(), "{}", place());

        let won: Vec<(&Rule, &Cut)> = steps
            .iter()
            .filter_map(|step| Some((&rules[step.rule], step.result.as_ref().ok()?)))
            .collect();
        applied += won.len();
        let mut off = vec![0; cart.items.len()];
        // Sổ hàng: mỗi dòng còn phải trả bao nhiêu cho mấy món.
        let mut price: Vec<i64> = cart.items.iter().map(|item| item.amount).collect();
        let mut paid: Vec<i64> = cart.items.iter().map(|item| item.quantity).collect();
        let (mut gifts, mut unlimited) = (0, false);
        for (rule, cut) in &won {
            let sum = |lines: &[(usize, i64)]| lines.iter().map(|one| one.1).sum::<i64>();
            assert_eq!((sum(&cut.lines), sum(&cut.own)), (cut.amount, cut.amount), "{}", place());
            assert!(cut.amount > 0 && cut.amount <= cut.base, "{}", place());
            assert!(rule.cap.is_none_or(|cap| cut.amount <= cap), "{}", place());
            assert!(rule.budget_left.is_none_or(|left| cut.amount <= left), "{}", place());
            assert!(rule.closed.is_none(), "{}", place());
            unlimited |= rule.legal_cap != Some(5_000) || !rule.enforce;
            for (at, amount) in &cut.lines {
                let item = &cart.items[*at];
                assert!(*amount > 0 && item.promotable, "{}", place());
                assert!(rule.with_price_lists || !item.from_price_list, "{}", place());
                assert!(item.tags.is_disjoint(&rule.exclude), "{}", place());
                // Hàng ngoài bộ không mang đồng nào của "mua X tặng Y".
                let of_set = cut.bought.iter().chain(&cut.reduced).any(|one| one.0 == *at);
                assert!(cut.reduced.is_empty() || of_set, "{}", place());
                off[*at] += amount;
            }
            for (at, units) in cut.bought.iter().chain(&cut.reduced) {
                // Không món nào vừa mua vừa được tặng, và món đã tặng thì không còn là hàng mua.
                let of = |all: &[(usize, i64)]| {
                    all.iter().find(|one| one.0 == *at).map_or(0, |one| one.1)
                };
                let both = of(&cut.bought) + of(&cut.reduced);
                assert!(*units > 0 && both <= paid[*at], "{}", place());
            }
            for (at, amount) in &cut.own {
                price[*at] -= amount;
            }
            for (at, units) in &cut.given {
                paid[*at] -= units;
                gifts += cart.items[*at].amount * units / cart.items[*at].quantity;
            }
        }
        let whole: i64 = cart.items.iter().map(|item| item.amount).sum();
        assert_eq!(price.iter().sum::<i64>(), whole - off.iter().sum::<i64>(), "{}", place());
        // Đồng lẻ của các phép làm tròn, mỗi khoản nhiều nhất một đồng mỗi dòng.
        let slack = i64::try_from((won.len() + 1) * (cart.items.len() + 1)).unwrap();
        let mut bought = 0;
        for (at, item) in cart.items.iter().enumerate() {
            assert!(off[at] <= item.amount && price[at] >= 0 && paid[at] >= 0, "{}", place());
            let normal = item.normal * paid[at] / item.quantity;
            bought += normal;
            // Món phải trả tiền không dưới nửa giá trước khuyến mại, trừ khi `catalog` đã tự bán rẻ hơn thế.
            let floor = (normal / 2).min(item.amount * paid[at] / item.quantity);
            assert!(unlimited || price[at] + slack >= floor, "dòng {at}: sàn {floor}: {}", place());
        }
        // Mọi quà cộng lại không quá nửa giá những món phải trả tiền.
        assert!(unlimited || gifts <= bought / 2 + slack, "quà {gifts} trên {bought}: {}", place());
        given_away += usize::from(gifts > 0);
        if let Some(cap) = cart.order_cap {
            assert!(off.iter().sum::<i64>() * 10_000 <= whole * i64::from(cap), "{}", place());
        }
        assert!(
            won.iter().filter(|(rule, _)| rule.code.is_some()).count() <= cart.max_codes,
            "{}",
            place()
        );
        let groups: Vec<&String> = won.iter().filter_map(|(rule, _)| rule.group.as_ref()).collect();
        assert_eq!(groups.iter().collect::<BTreeSet<_>>().len(), groups.len(), "{}", place());
        assert!(won.len() == 1 || won.iter().all(|(rule, _)| !rule.exclusive), "{}", place());

        // Bỏ bớt chương trình nào đi người mua cũng không được giảm nhiều hơn: thêm khuyến mại không bao giờ làm ai thiệt.
        let total = |steps: &[Step]| -> i64 {
            steps.iter().filter_map(|step| Some(step.result.as_ref().ok()?.amount)).sum()
        };
        for skip in 0..rules.len() {
            let mut fewer = rules.clone();
            fewer.remove(skip);
            let less = total(&goods(&cart, &fewer).unwrap());
            worse += usize::from(less > total(&steps));
            compared += 1;
        }

        // Thứ tự bỏ vào giỏ, thứ tự nạp chương trình không đổi một đồng nào.
        let (mut items, mut order) = (items, (0..rules.len()).collect::<Vec<_>>());
        items.reverse();
        order.rotate_left(1);
        let turned: Vec<Rule> = order.iter().map(|at| rules[*at].clone()).collect();
        let mut again = basket(items);
        (again.order_cap, again.max_codes) = (cart.order_cap, cart.max_codes);
        let answers = |steps: &[Step], rules: &[Rule]| -> Vec<(Uuid, Result<Cut, Reason>)> {
            steps.iter().map(|step| (rules[step.rule].id, step.result.clone())).collect()
        };
        let twice = goods(&again, &turned).unwrap();
        assert_eq!(answers(&twice, &turned), answers(&steps, &rules), "{}", place());
    }
    assert_eq!(worse, 0, "trên {compared} lần so");
    assert!(given_away > 100, "phải có quà thật: {given_away}");
    assert!(applied > 2_000, "bộ sinh phải đụng tới phép tính: {applied}");
}
