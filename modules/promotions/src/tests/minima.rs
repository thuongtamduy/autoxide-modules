//! Đơn thật: quà khai giá vốn có giá trị tối thiểu, mã phí giao ở mọi luồng, trả hàng theo thứ tự bất kỳ, giá theo số lượng đứng sau quà.
use super::*;

fn vs(ids: &[&str]) -> Value {
    ids.iter().map(|id| json!({"kind": "variant", "id": id})).collect()
}
fn gift(title: &str, include: &[&str], gifts: &[&str], buy: i64) -> Value {
    json!({"title": title, "name": title, "include": vs(include), "gifts": vs(gifts),
        "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": buy, "get_quantity": 1}})
}
fn delivery() -> Value {
    json!({"title": "Free delivery", "benefit": {"kind": "shipping_percent", "percent": "100"}})
}
async fn at_cost(store: &Store, change: Value) -> String {
    let made = store.drafts(change).await;
    let uri = format!("/promotions/programs/{made}");
    let legal = json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"});
    ok(store, "boss", "PUT", &format!("{uri}/legal"), Some(legal)).await;
    ok(store, "boss", "POST", &format!("{uri}/activate"), None).await;
    made
}

/// Free delivery from 100.000 (declared at cost), a gift for A; cart A 100.000 + its gift 50.000 + a sticker of 2.000.
#[tokio::test]
async fn delivery_at_cost_with_a_minimum() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g, s) = (
            store.goods("A", 100_000).await,
            store.goods("G", 50_000).await,
            store.goods("S", 2_000).await,
        );
        store.runs(gift("Buy A get G", &[&a], &[&g], 1)).await;
        let mut free = delivery();
        free["min_amount_minor"] = json!(100_000);
        free["include"] = vs(&[&a, &s]);
        at_cost(&store, free).await;
        let plain = store.guest_buys(&[(&a, 1), (&g, 1)], json!({})).await;
        assert_eq!(minor(&store.seen(&plain).await["amounts"], "shipping_minor"), 30_000);
        let order = store.guest_buys(&[(&a, 1), (&g, 1), (&s, 1)], json!({})).await;
        let seen = store.seen(&order).await;
        assert_eq!(
            minor(&seen["amounts"], "shipping_minor"),
            30_000,
            "{:#}\n{}",
            seen["discounts"],
            seen["amounts"]
        );
    })
    .await
    .unwrap();
}

/// "Orders from 300.000 get K" (declared at cost), a gift for A; cart 3 A, 2 G, K.
#[tokio::test]
async fn gift_at_cost_with_a_minimum() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g, h) = (
            store.goods("A", 100_000).await,
            store.goods("G", 50_000).await,
            store.goods("K", 200_000).await,
        );
        let mut spend = gift("From 300.000 get K", &[&a], &[&h], 1);
        merge(
            &mut spend,
            json!({"min_amount_minor": 300_000, "priority": 1, "benefit": {"max_sets": 1}}),
        );
        at_cost(&store, spend).await;
        store.runs(gift("Buy A get G", &[&a], &[&g], 1)).await;
        let order = store.guest_buys(&[(&a, 3), (&g, 2), (&h, 1)], json!({})).await;
        let seen = store.seen(&order).await;
        assert_eq!(seen["discounts"].as_array().unwrap().len(), 1, "{:#}", seen["discounts"]);
    })
    .await
    .unwrap();
}

/// A delivery code in every flow, alone and next to other codes.
#[tokio::test]
async fn delivery_codes_everywhere() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 200_000).await;
        let (ship, _) = store.runs_with_code("SHIP1", delivery(), json!({})).await;
        for (code, terms) in [("SHIP2", json!({})), ("SHIPOLD", json!({"max_uses": 1}))] {
            ok(&store, "boss", "POST", "/promotions/codes", Some(json!({"program_id": ship, "code": code, "terms": terms}))).await;
        }
        store.runs_with_code("SALE10", json!({}), json!({})).await;
        store.runs_with_code("SALE20", json!({"benefit": {"percent": "20"}}), json!({})).await;
        store.runs_with_code("BIG", json!({"min_amount_minor": 9_000_000}), json!({})).await;
        store.guest_buys(&[(&a, 1)], typed(&["SHIPOLD"])).await;
        let cart = store.guest_cart(&[(&a, 1)]).await;
        // (codes, fee left, goods taken off, refused)
        #[allow(clippy::type_complexity)]
        let cases: Vec<(&[&str], i64, i64, &[(&str, &str)])> = vec![
            (&["SHIP1"], 0, 0, &[]),
            (&["ship-1"], 0, 0, &[]),
            (&["SHIP1", "ship1"], 0, 0, &[]),
            (&["NOPE", "SHIP1"], 0, 0, &[("NOPE", "not_usable")]),
            (&["SHIP1", "NOPE"], 0, 0, &[("NOPE", "not_usable")]),
            (&["BIG", "SHIP1"], 0, 0, &[("BIG", "not_usable")]),
            (&["SHIPOLD", "SHIP1"], 0, 0, &[("SHIPOLD", "not_usable")]),
            (&["SHIP1", "SHIPOLD"], 0, 0, &[("SHIPOLD", "not_usable")]),
            (&["SHIP1", "SHIP2"], 0, 0, &[("SHIP2", "not_combined")]),
            (&["SALE10", "SHIP1"], 0, 20_000, &[]),
            (&["SHIP1", "SALE10"], 0, 20_000, &[]),
            (&["SHIP1", "SALE10", "SALE20"], 0, 40_000, &[("SALE10", "not_combined")]),
            (&["NOPE", "SALE10", "SHIPOLD", "SHIP2", "SHIP1", "SALE20", "BIG"], 0, 40_000, &[("NOPE", "not_usable"), ("SHIPOLD", "not_usable"), ("SHIP1", "not_combined"), ("SALE10", "not_combined"), ("BIG", "not_usable")]),
            (&["SHIPOLD"], 30_000, 0, &[("SHIPOLD", "not_usable")]),
        ];
        for (n, (codes, fee, off, said)) in cases.iter().enumerate() {
            let quote = store.quote("", Some(&cart), typed(codes)).await;
            assert_eq!((minor(&quote, "shipping_minor"), minor(&quote, "discount_minor")), (*fee, *off), "{codes:?} {quote:#}");
            let mut told: Vec<(String, String)> = quote["refused_codes"].as_array().unwrap().iter().map(|x| (text(&x["code"]), text(&x["reason"]))).collect();
            told.sort();
            let mut want: Vec<(String, String)> = said.iter().map(|x| (x.0.to_owned(), x.1.to_owned())).collect();
            want.sort();
            assert_eq!(told, want, "{codes:?}");
            // before a way to deliver is chosen
            let early = store.quote("", Some(&cart), json!({"shipping_method": null, "discount_codes": codes})).await;
            let mut told: Vec<(String, String)> = early["refused_codes"].as_array().unwrap().iter().map(|x| (text(&x["code"]), text(&x["reason"]))).collect();
            told.sort();
            assert_eq!(told, want, "early {codes:?}");
            // the same as the trial of the staff
            let trial = store.tries(&[(&a, 1)], json!({"codes": codes, "shipping_fee_minor": 30_000})).await;
            assert_eq!(minor(&trial, "total_minor"), minor(&quote, "total_minor"), "{codes:?} {trial:#}");
            // staff and buyer for real
            let staff = json!({"key": format!("s{n}"), "org_id": root(&store).as_uuid(), "name": "A", "phone": "0912345678", "shipping_method": store.delivery,
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"},
                "payment_method": "cod", "lines": [{"variant_id": a, "quantity": 1}], "discount_codes": codes});
            let (status, answer) = call(&store, "boss", "POST", "/orders", Some(staff)).await;
            let mut order = store.order(&format!("c{n}"), minor(&quote, "total_minor"));
            merge(&mut order, json!({"cart_key": cart, "discount_codes": codes}));
            let buys = store.guest_cart(&[(&a, 1)]).await;
            order["cart_key"] = json!(buys);
            let (web, bought) = call(&store, "", "POST", "/orders/checkout", Some(order)).await;
            assert_eq!((status.is_success(), web.is_success()), (said.is_empty(), said.is_empty()), "{codes:?} {answer} {bought}");
            if said.is_empty() {
                assert_eq!(minor(&bought["data"]["order"]["amounts"], "total_minor"), minor(&quote, "total_minor"), "{bought:#}");
                assert_eq!(minor(&store.seen(&answer["data"]).await["amounts"], "total_minor"), minor(&quote, "total_minor"));
            }
        }
        drain(&store).await;
        audit(&store).await;
    }).await.unwrap();
}

struct Rng(u64);
impl Rng {
    fn n(&mut self, lo: i64, hi: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        lo + i64::try_from(self.0 % u64::try_from(hi - lo + 1).unwrap()).unwrap()
    }
}

/// Orders with a set of goods of two tax rates, goods on sale and stacked programs; parts come back in any order, two requests open at once, one refused.
#[tokio::test]
async fn returns_in_any_order() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let mut d = Rng(0x7777_1234_abcd_0001);
        let a = store.goods("A", 91_113).await;
        let b = store.goods_with("B", 47_777, json!({"tax_category": "vat.standard"})).await.1;
        let c = store.goods_with("C", 23_459, json!({"tax_category": "vat.reduced"})).await.1;
        let body = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Set"}], "variants": [{"sku": "SET", "price": {"amount_minor": 150_001}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let (product, set) = (id(&made), id(&made["variants"][0]));
        let inside = json!({"components": [{"variant_id": a, "quantity": 1}, {"variant_id": b, "quantity": 2}]});
        ok(&store, "boss", "PUT", &format!("/catalog/products/{product}/variants/{set}/components"), Some(inside)).await;
        ok(&store, "boss", "POST", &format!("/catalog/products/{product}/put-on-sale"), None).await;
        let sale = json!({"org_id": root(&store).as_uuid(), "ends_at": "2026-08-31T00:00:00Z", "items": [{"variant_id": b, "amount_minor": 31_111}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(sale)).await;
        store.clock().advance(Duration::from_mins(5));
        drain(&store).await;
        let all = [&a, &b, &c, &set];
        for round in 0..10 {
            let mut plans = Vec::new();
            for n in 0..d.n(2, 4) {
                let one = all[usize::try_from(d.n(0, 3)).unwrap()];
                let mut plan = match d.n(0, 5) {
                    0 | 1 => gift(&format!("G{n}"), &[one, &set], &[[&b, &c][usize::try_from(d.n(0, 1)).unwrap()]], d.n(1, 2)),
                    2 => json!({"benefit": {"kind": "buy_get", "percent": "50", "buy_quantity": 1, "get_quantity": 1}}),
                    3 => json!({"benefit": {"kind": "amount", "percent": null, "amount_minor": d.n(1_000, 90_000)}}),
                    4 => json!({"benefit": {"percent": d.n(1, 50).to_string()}}),
                    _ => json!({"include": vs(&[one]), "benefit": {"kind": "amount_each", "percent": null, "amount_minor": d.n(1_000, 20_000)}}),
                };
                plan["title"] = json!(format!("P{n}"));
                plan["priority"] = json!(n);
                plans.push(store.runs(plan).await);
            }
            plans.push(store.runs(json!({"title": "ship", "benefit": {"kind": "shipping_amount", "percent": null, "amount_minor": d.n(1_000, 29_000)}})).await);
            for one in all {
                let page = ok(&store, "", "GET", &format!("/promotions/public/prices?variant_ids={one}"), None).await;
                let trial = store.tries(&[(one, 1)], json!({})).await;
                let shown = page[0].clone();
                assert_eq!(minor(&shown, "price_minor"), minor(&trial, "total_minor"), "{shown} {trial:#}");
            }
            let mut wanted: Vec<(&str, i64)> = Vec::new();
            for one in all { let q = d.n(0, 4); if q > 0 { wanted.push((one, q)); } }
            if wanted.is_empty() { wanted.push((&a, 2)); }
            let order = store.guest_buys(&wanted, json!({})).await;
            for step in ["confirm", "ship", "deliver"] { store.step(&order, step).await; }
            let seen = store.seen(&order).await;
            let parts: Vec<Value> = seen["lines"].as_array().unwrap().iter().flat_map(|l| l["parts"].as_array().unwrap().clone()).collect();
            let goods: i64 = parts.iter().map(|p| minor(p, "total_minor")).sum();
            let tax: i64 = parts.iter().map(|p| minor(p, "tax_minor")).sum();
            assert_eq!(goods + minor(&seen["amounts"], "shipping_minor"), minor(&seen["amounts"], "total_minor"));
            let discounts: i64 = seen["discounts"].as_array().unwrap().iter().filter(|x| x["on_shipping"] == false).map(|x| minor(x, "amount_minor")).sum();
            assert_eq!(goods + discounts, minor(&seen["amounts"], "goods_minor"), "{seen:#}");
            let mut left: Vec<(String, i64)> = parts.iter().map(|p| (id(p), minor(p, "quantity"))).collect();
            let (mut back, mut back_tax, mut n) = (0, 0, 0);
            while left.iter().any(|x| x.1 > 0) {
                let mut open = Vec::new();
                for _ in 0..2 {
                    let mut lines = Vec::new();
                    for x in &mut left { let q = d.n(0, x.1); if q > 0 { lines.push(json!({"part_id": x.0, "quantity": q})); x.1 -= q; } }
                    if lines.is_empty() { continue; }
                    n += 1;
                    let body = json!({"order_id": id(&seen), "key": format!("r{round}-{n}"), "reason": "defective", "lines": lines});
                    open.push((id(&ok(&store, "boss", "POST", "/orders/returns", Some(body)).await), lines));
                }
                open.reverse();
                for (at, lines) in open {
                    if d.n(0, 4) == 0 {
                        ok(&store, "boss", "POST", &format!("/orders/returns/{at}/reject"), Some(json!({"answer": "no"}))).await;
                        for l in lines { let slot = left.iter_mut().find(|x| json!(x.0) == l["part_id"]).unwrap(); slot.1 += minor(&l, "quantity"); }
                        continue;
                    }
                    let got = ok(&store, "boss", "POST", &format!("/orders/returns/{at}/receive"), Some(json!({"refund_shipping": false}))).await;
                    back += minor(&got, "total_minor");
                    back_tax += minor(&got, "tax_minor");
                    assert!(back <= goods && back_tax <= tax);
                }
                assert!(n < 45);
            }
            assert_eq!((back, back_tax), (goods, tax), "{seen:#}");
            for made in plans { ok(&store, "boss", "POST", &format!("/promotions/programs/{made}/end"), Some(json!({"reason": "other"}))).await; }
        }
        audit_tenant(&store.default_tenant()).await;
    }).await.unwrap();
}

/// Quantity prices that give nothing at 5 and 10% at 3, next to a gift that takes the fifth.
#[tokio::test]
async fn tiers_behind_a_gift() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, b) = (store.goods("A", 80_000).await, store.goods("B", 100_000).await);
        store.runs(gift("Buy 2 B get A", &[&b], &[&a], 2)).await;
        store.runs(json!({"title": "Tiers", "include": vs(&[&a]), "benefit": {"kind": "tiers", "percent": null,
            "tiers": [{"from_quantity": 3, "percent": "10"}, {"from_quantity": 5, "price_minor": 90_000}]}})).await;
        let trial = store.tries(&[(&a, 5), (&b, 2)], json!({})).await;
        assert_eq!(minor(&trial, "discount_minor"), 112_000, "{:#}", trial["steps"]);
    }).await.unwrap();
}

/// Preview with two codes that lose: the free delivery is counted without the gift that fills its legal room, and comes back when the codes are taken off.
#[tokio::test]
async fn preview_with_lost_codes() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let method = json!({"org_id": root(&store).as_uuid(), "method": {"name": "Far", "fee_minor": 60_000, "pickup": false}});
        let far = id(&ok(&store, "boss", "POST", "/orders/shipping-methods", Some(method)).await);
        let (a, g) = (store.goods("A", 200_000).await, store.goods("G", 100_000).await);
        let of = |n: i64, buy: i64, group: Value| {
            let mut x = gift(&format!("R{n}"), &[&a], &[&g], buy);
            merge(&mut x, json!({"priority": n, "exclusion_group": group}));
            x
        };
        store.runs(of(1, 2, json!("x"))).await;
        store.runs(of(2, 1, json!(null))).await;
        store.runs_with_code("LOST3", of(3, 1, json!("x")), json!({})).await;
        store.runs(of(4, 2, json!(null))).await;
        store.runs_with_code("LOST5", of(5, 2, json!(null)), json!({})).await;
        store.runs(delivery()).await;
        let cart = store.guest_cart(&[(&a, 2), (&g, 2)]).await;
        let plain = store.quote("", Some(&cart), json!({"shipping_method": far})).await;
        let lost = store.quote("", Some(&cart), json!({"shipping_method": far, "discount_codes": ["LOST3", "LOST5"]})).await;
        assert_eq!((minor(&lost, "discount_minor"), minor(&lost, "shipping_minor")), (200_000, 60_000), "with lost codes {:#} without {:#}", lost["discounts"], plain["discounts"]);
    }).await.unwrap();
}
