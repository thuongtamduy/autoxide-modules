//! Đơn thật của những giỏ từng bị tính sai: quà chồng lên quà, hạn mức khác nhau, giỏ nhiều dòng; và đơn ngẫu nhiên từ xem trước tới trả hàng.
use super::*;

fn only(ids: &[&str]) -> Value {
    ids.iter().map(|id| json!({"kind": "variant", "id": id})).collect()
}
fn gift(title: &str, priority: i64, include: &[&str], gifts: &[&str], buy: i64, get: i64) -> Value {
    json!({"title": title, "name": title, "priority": priority, "include": only(include), "gifts": only(gifts),
        "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": buy, "get_quantity": get}})
}
async fn declared(store: &Store, change: Value, legal: Value) -> String {
    let made = store.drafts(change).await;
    let uri = format!("/promotions/programs/{made}");
    ok(store, "boss", "PUT", &format!("{uri}/legal"), Some(legal)).await;
    ok(store, "boss", "POST", &format!("{uri}/activate"), None).await;
    made
}
fn line<'a>(seen: &'a Value, variant: &str) -> &'a Value {
    seen["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|one| one["variant_id"] == json!(variant))
        .unwrap()
}
async fn takes_back(store: &Store, seen: &Value, key: &str, variant: &str, count: i64) -> i64 {
    let part = &line(seen, variant)["parts"][0]["id"];
    let body = json!({"order_id": seen["id"], "key": key, "reason": "defective", "lines": [{"part_id": part, "quantity": count}]});
    let made = id(&ok(store, "boss", "POST", "/orders/returns", Some(body)).await);
    let got = ok(
        store,
        "boss",
        "POST",
        &format!("/orders/returns/{made}/receive"),
        Some(json!({"refund_shipping": false})),
    )
    .await;
    minor(&got, "total_minor")
}

/// Quà khai giá vốn, trần của chương trình / của nút hạ xuống.
#[tokio::test]
async fn qua_gia_von_bi_tran_chuong_trinh_ha_xuong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g) = (store.goods("A", 200_000).await, store.goods("G", 100_000).await);
        let mut plan = gift("Mua A tặng G", 1, &[&a], &[&g], 1, 1);
        plan["benefit"]["max_discount_minor"] = json!(80_000);
        declared(
            &store,
            plan,
            json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"}),
        )
        .await;
        let trial = store.tries(&[(&a, 1), (&g, 1)], json!({})).await;
        assert!(minor(&trial, "discount_minor") <= 50_000, "{}", trial["steps"]);
        let order = store.guest_buys(&[(&a, 1), (&g, 1)], json!({})).await;
        assert!(minor(&store.seen(&order).await["amounts"], "discount_minor") <= 50_000);
    })
    .await
    .unwrap();
}

/// Như trên, trần của cả đơn (`max_percent` của nút).
#[tokio::test]
async fn qua_gia_von_bi_tran_ca_don_ha_xuong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        settle_in(&store, root(&store).as_uuid(), json!({"max_percent": "25"})).await;
        let (a, g) = (store.goods("A", 200_000).await, store.goods("G", 100_000).await);
        declared(
            &store,
            gift("Mua A tặng G", 1, &[&a], &[&g], 1, 1),
            json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"}),
        )
        .await;
        let trial = store.tries(&[(&a, 1), (&g, 1)], json!({})).await;
        assert!(minor(&trial, "discount_minor") <= 50_000, "{}", trial["steps"]);
    })
    .await
    .unwrap();
}

/// C trên đơn, trong đợt tập trung: P1 không khai gì.
#[tokio::test]
async fn dot_tap_trung_khong_noi_han_muc_cua_chuong_trinh_khac() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        store.clock().set(at("2026-12-10T03:00:00Z"));
        let (a, g) = (store.goods("A", 100_000).await, store.goods("G", 50_000).await);
        let dates = json!({"starts_at": "2026-12-10T00:00:00Z", "ends_at": "2026-12-20T00:00:00Z"});
        let mut first = gift("Mua 1 A tặng 1 G", 1, &[&a], &[&g], 1, 1);
        merge(&mut first, dates.clone());
        store.runs(first).await;
        let mut second = gift("Mua 1 A tặng 1 A", 2, &[&a], &[], 1, 1);
        second["benefit"]["max_sets"] = json!(1);
        merge(&mut second, dates);
        declared(&store, second, json!({"exemption": "concentrated_period"})).await;
        let order = store.guest_buys(&[(&a, 4), (&g, 4)], json!({})).await;
        let seen = store.seen(&order).await;
        // Ba A phải trả tiền: P1 tặng nhiều nhất 3 × 50.000.
        assert!(minor(&seen["amounts"], "discount_minor") <= 250_000, "{}", seen["discounts"]);
    })
    .await
    .unwrap();
}

/// Bút "tặng" mà phải trả 15.000.
#[tokio::test]
async fn them_mon_re_khong_lam_mat_qua() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (laptop, sticker, pad, pen) = (
            store.goods("LAPTOP", 20_000_000).await,
            store.goods("STICKER", 10_000).await,
            store.goods("PAD", 50_000).await,
            store.goods("PEN", 20_000).await,
        );
        store.runs(gift("Mua laptop tặng lót chuột", 1, &[&laptop], &[&pad], 1, 1)).await;
        store.runs(gift("Mua 1 món tặng bút", 2, &[&laptop, &sticker], &[&pen], 1, 1)).await;
        let without = store.guest_buys(&[(&laptop, 1), (&pad, 1), (&pen, 1)], json!({})).await;
        assert_eq!(minor(&store.seen(&without).await["amounts"], "discount_minor"), 70_000);
        let order =
            store.guest_buys(&[(&laptop, 1), (&sticker, 1), (&pad, 1), (&pen, 1)], json!({})).await;
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "discount_minor"), 70_000, "{}", seen["discounts"]);
    })
    .await
    .unwrap();
}

/// Mua 4 A tặng G, và mua 3 A tặng 1 A; giỏ 4 A.
#[tokio::test]
async fn mon_duoc_tang_khong_lam_ra_qua_khac() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g) = (store.goods("A", 100_000).await, store.goods("G", 40_000).await);
        store.runs(gift("Mua 4 A tặng G", 1, &[&a], &[&g], 4, 1)).await;
        store.runs(gift("Mua 3 A tặng 1 A", 2, &[&a], &[], 3, 1)).await;
        let order = store.guest_buys(&[(&a, 4), (&g, 1)], json!({})).await;
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "discount_minor"), 100_000, "{}", seen["discounts"]);
    })
    .await
    .unwrap();
}

struct Dice(u64);
impl Dice {
    fn within(&mut self, low: i64, high: i64) -> i64 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        low + i64::try_from((self.0 >> 33) % u64::try_from(high - low + 1).unwrap()).unwrap()
    }
}

/// Đơn ngẫu nhiên nhiều chương trình quà: xem trước = thử giỏ = đơn, thuế theo mức, trả tập con bất kỳ.
async fn random_orders(test: &TestDatabase, seed: u64) {
    let store = store(test).await;
    let mut d = Dice(seed);
    let a = store.goods("A", 133_333).await;
    let b = store.goods_with("B", 254_001, json!({"tax_category": "vat.standard"})).await.1;
    let c = store.goods_with("C", 37_777, json!({"tax_category": "vat.reduced"})).await.1;
    let g = store.goods_with("G", 29_999, json!({"tax_category": "vat.not_subject"})).await.1;
    let h = store.goods_with("H", 61_111, json!({"tax_category": "vat.standard"})).await.1;
    let sale = json!({"org_id": root(&store).as_uuid(), "ends_at": "2026-08-31T00:00:00Z", "items": [{"variant_id": h, "amount_minor": 41_111}]});
    ok(&store, "boss", "POST", "/catalog/price-changes", Some(sale)).await;
    store.clock().advance(Duration::from_mins(5));
    drain(&store).await;
    let all = [&a, &b, &c, &g, &h];
    let (mut several, mut kept) = (0, 0);
    for round in 0..12 {
        let mut plans = Vec::new();
        for n in 0..d.within(2, 5) {
            let title = format!("KM {n}");
            let (one, two) = (
                all[usize::try_from(d.within(0, 4)).unwrap()],
                all[usize::try_from(d.within(0, 4)).unwrap()],
            );
            let mut plan = match d.within(0, 6) {
                0..=2 => {
                    let free = [&g, &h][usize::try_from(d.within(0, 1)).unwrap()];
                    // Hàng tặng chính là hàng phải mua thì không lập được.
                    let one = if one == free && two == free { &a } else { one };
                    gift(&title, n, &[one, two], &[free], d.within(1, 2), 1)
                }
                3 => gift(&title, n, &[one, two], &[], d.within(2, 3), 1),
                4 => {
                    json!({"title": title, "priority": n, "benefit": {"percent": d.within(1, 50).to_string()}})
                }
                5 => {
                    json!({"title": title, "priority": n, "benefit": {"kind": "amount", "percent": null, "amount_minor": d.within(1_000, 200_000)}})
                }
                _ => {
                    json!({"title": title, "priority": n, "benefit": {"kind": "shipping_percent", "percent": d.within(10, 100).to_string()}})
                }
            };
            if d.within(0, 4) == 0 && plan["benefit"]["kind"] == "buy_get" {
                plan["benefit"]["max_discount_minor"] = json!(d.within(5_000, 60_000));
            }
            plans.push(store.runs(plan).await);
        }
        let mut wanted: Vec<(&str, i64)> = Vec::new();
        for one in all {
            let count = d.within(0, 4);
            if count > 0 {
                wanted.push((one, count));
            }
        }
        if wanted.is_empty() {
            wanted.push((&a, 3));
        }
        let trial = store.tries(&wanted, json!({"shipping_fee_minor": 30_000})).await;
        let cart = store.guest_cart(&wanted).await;
        let quote = store.quote("", Some(&cart), json!({})).await;
        let mut body = store.order(&format!("z-{round}"), minor(&quote, "total_minor"));
        body["cart_key"] = json!(cart);
        let first = ok(&store, "", "POST", "/orders/checkout", Some(body.clone())).await;
        let again = ok(&store, "", "POST", "/orders/checkout", Some(body)).await;
        assert_eq!(first["order"]["id"], again["order"]["id"]);
        let order = first["order"].clone();
        let seen = store.seen(&order).await;
        let total = minor(&seen["amounts"], "total_minor");
        assert_eq!(
            (minor(&quote, "total_minor"), minor(&trial, "total_minor")),
            (total, total),
            "{seen:#}\n{trial:#}"
        );
        assert_eq!(minor(&trial, "discount_minor"), minor(&seen["amounts"], "discount_minor"));
        for one in trial["lines"].as_array().unwrap() {
            let own = line(&seen, one["variant_id"].as_str().unwrap());
            assert_eq!(minor(one, "discount_minor"), minor(own, "discount_minor"));
            assert_eq!(minor(one, "total_minor"), minor(own, "total_minor"));
        }
        let applied: Vec<&Value> =
            trial["steps"].as_array().unwrap().iter().filter(|s| s["reason"].is_null()).collect();
        let listed = seen["discounts"].as_array().unwrap();
        assert_eq!(applied.len(), listed.len());
        several += usize::from(applied.len() > 1);
        for (step, kept) in applied.iter().zip(listed) {
            for name in ["amount_minor", "explanation"] {
                assert_eq!(step[name], kept[name], "{step}\n{kept}");
            }
            // Bản chép giải thích nói đúng số đã trừ.
        }
        // Thuế: mỗi mức một phép làm tròn trên tổng đã gồm thuế.
        let mut rates: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        let goods =
            seen["lines"].as_array().unwrap().iter().flat_map(|l| l["parts"].as_array().unwrap());
        for part in goods {
            let one = rates.entry(text(&part["tax_rate"])).or_default();
            *one = (one.0 + minor(part, "total_minor"), one.1 + minor(part, "tax_minor"));
        }
        let ship = minor(&seen["amounts"], "shipping_minor");
        let mut tax = 0;
        rates.entry("8%".into()).or_default().0 += ship;
        for (rate, (gross, _)) in &rates {
            let r = match rate.as_str() {
                "8%" => 8,
                "10%" => 10,
                "5%" => 5,
                _ => 0,
            };
            tax += (2 * gross * r + 100 + r) / (2 * (100 + r));
        }
        assert_eq!(minor(&seen["amounts"], "tax_minor"), tax, "{rates:?}");
        // Hạn mức: tiền hàng còn lại không dưới nửa giá các món trả tiền thì cũng không dưới 1/3 giá thường của cả giỏ (quà ≤ 50% hàng mua, giảm ≤ 50%).
        let normal: i64 = trial["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| {
                l["regular_minor"]
                    .as_i64()
                    .or(l["normal_minor"].as_i64())
                    .unwrap_or_else(|| minor(l, "amount_minor"))
            })
            .sum();
        let left: i64 =
            trial["lines"].as_array().unwrap().iter().map(|l| minor(l, "total_minor")).sum();
        assert!(left * 3 + 10 >= normal, "{left} {normal}");
        // Giảm tay sau đó.
        let mut due = total;
        if d.within(0, 2) == 0 {
            let less = json!({"discount": {"amount_minor": 7_777, "label": "x"}});
            let after = ok(
                &store,
                "boss",
                "POST",
                &format!("/orders/{}/lower-price", id(&order)),
                Some(less),
            )
            .await;
            due = minor(&after, "total_minor");
            assert_eq!(due, total - 7_777.min(total - ship));
        }
        for step in ["confirm", "ship", "deliver"] {
            store.step(&order, step).await;
        }
        let seen = store.seen(&order).await;
        let mut back = 0;
        for (n, (variant, count)) in wanted.iter().enumerate() {
            let take = d.within(0, *count);
            if take == 0 {
                kept += 1;
                continue;
            }
            let paid = minor(line(&seen, variant), "total_minor");
            let got = takes_back(&store, &seen, &format!("r{n}"), variant, take).await;
            // Chia đều theo số món, lệch nhiều nhất một đồng mỗi món.
            assert!(
                (got * count - paid * take).abs() <= count * count,
                "{got} {paid} {take}/{count}"
            );
            back += got;
            if take < *count {
                back += takes_back(&store, &seen, &format!("s{n}"), variant, count - take).await;
                assert!(back <= due);
            }
        }
        assert!(back <= due - ship);
        for made in plans {
            ok(
                &store,
                "boss",
                "POST",
                &format!("/promotions/programs/{made}/end"),
                Some(json!({"reason": "other"})),
            )
            .await;
        }
        audit_tenant(&store.default_tenant()).await;
    }
    assert!(several >= 3, "{several} {kept}");
}

#[tokio::test]
async fn don_ngau_nhien() {
    TestDatabase::run(async |test| random_orders(test, 5).await).await.unwrap();
}

#[tokio::test]
async fn don_ngau_nhien_hat_giong_khac() {
    TestDatabase::run(async |test| random_orders(test, 99_991).await).await.unwrap();
}

/// Hàng giữa đã được tặng hết; mua 3 tặng 1 phải tặng món RẺ nhất còn lại.
#[tokio::test]
async fn tang_mon_re_nhat_con_lai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let dear = store.goods("DEAR", 100_000).await;
        let small = store.goods("SMALL", 20_000).await;
        let cheap = store.goods("CHEAP", 60_000).await;
        store.runs(gift("Mua DEAR tặng SMALL", 1, &[&dear], &[&small], 1, 1)).await;
        store.runs(gift("Mua 3 tặng 1", 2, &[&dear, &small, &cheap], &[], 3, 1)).await;
        let order = store.guest_buys(&[(&dear, 4), (&small, 1), (&cheap, 1)], json!({})).await;
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "discount_minor"), 80_000, "{}", seen["discounts"]);
    })
    .await
    .unwrap();
}

/// Giỏ nhiều dòng, hai chương trình quà.
#[tokio::test]
async fn gio_nhieu_dong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let mut d = Dice(3);
        let mut all = Vec::new();
        for n in 0..60 {
            let body = json!({"kind": "service", "tax_category": "vat.standard_reducible", "translations": [{"locale": "vi", "name": format!("H{n}")}],
                "variants": [{"sku": format!("S{n}"), "price": {"amount_minor": d.within(10, 300) * 1_000}}]});
            let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
            ok(&store, "boss", "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
            all.push(id(&made["variants"][0]));
        }
        let ids: Vec<&str> = all.iter().map(String::as_str).collect();
        store.runs(gift("Mua 2 tặng 1", 1, &[], &[], 2, 1)).await;
        store.runs(gift("Mua 4 tặng 1", 2, &[], &[], 4, 1)).await;
        for round in 0..6 {
            let lines: Vec<(&str, i64)> = ids.iter().skip(round).step_by(1 + round % 2).map(|one| (*one, 1)).collect();
            let lines: Vec<Value> = lines.iter().map(|(v, n)| json!({"variant_id": v, "quantity": n})).collect();
            let (status, answer) = call(&store, "boss", "POST", "/promotions/evaluate", Some(json!({"org_id": root(&store).as_uuid(), "lines": lines}))).await;
            assert_eq!(status.as_u16(), 200, "vòng {round}: {answer}");
        }
        let cart: Vec<(&str, i64)> = ids.iter().map(|one| (*one, 1)).collect();
        let cart = store.guest_cart(&cart).await;
        let (status, answer) = call(&store, "", "POST", "/orders/checkout/quote", Some(json!({"cart_key": cart}))).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
    }).await.unwrap();
}

/// Đúng 24 dòng, người mua thật xem trước và đặt hàng.
#[tokio::test]
async fn nguoi_mua_24_dong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let mut d = Dice(3);
        let mut all = Vec::new();
        for n in 0..24 {
            all.push(
                goods_at(
                    &store,
                    &format!("S{n}"),
                    d.within(10, 300) * 1_000,
                    None,
                    json!({"kind": "service"}),
                )
                .await
                .1,
            );
        }
        store.runs(gift("Mua 2 tặng 1", 1, &[], &[], 2, 1)).await;
        store.runs(gift("Mua 4 tặng 1", 2, &[], &[], 4, 1)).await;
        let mut failed = Vec::new();
        for skip in 0..4 {
            let cart: Vec<(&str, i64)> =
                all.iter().skip(skip).map(|one| (one.as_str(), 1)).collect();
            let cart = store.guest_cart(&cart).await;
            let (status, _) =
                call(&store, "", "POST", "/orders/checkout/quote", Some(json!({"cart_key": cart})))
                    .await;
            failed.push(status.as_u16());
        }
        assert_eq!(failed, [200; 4]);
    })
    .await
    .unwrap();
}

/// Mua bếp tặng nồi, mua nồi tặng muỗng, quà khai theo giá vốn. Trả bếp và nồi, giữ muỗng.
#[tokio::test]
async fn qua_cua_qua() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (stove, pot, spoon) = (
            store.goods("BEP", 5_000_000).await,
            store.goods("NOI", 1_000_000).await,
            store.goods("MUONG", 200_000).await,
        );
        store.runs(gift("Mua nồi tặng muỗng", 1, &[&pot], &[&spoon], 1, 1)).await;
        declared(
            &store,
            gift("Mua bếp tặng nồi", 2, &[&stove], &[&pot], 1, 1),
            json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"}),
        )
        .await;
        let order = store.guest_buys(&[(&stove, 1), (&pot, 1), (&spoon, 1)], json!({})).await;
        for step in ["confirm", "ship", "deliver"] {
            store.step(&order, step).await;
        }
        let seen = store.seen(&order).await;
        let paid =
            minor(&seen["amounts"], "total_minor") - minor(&seen["amounts"], "shipping_minor");
        let back = takes_back(&store, &seen, "1", &stove, 1).await
            + takes_back(&store, &seen, "2", &pot, 1).await;
        assert!(back < paid, "trả {paid}, hoàn {back} mà còn giữ muỗng: {}", seen["discounts"]);
    })
    .await
    .unwrap();
}

/// The 0 dong sample, over REST: preview and order.
#[tokio::test]
async fn hang_mau_khong_lam_mat_qua() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let shirt = store.goods("SHIRT", 100_000).await;
        let sample = store.goods("SAMPLE", 0).await;
        store.runs(json!({"title": "Mua 2 tặng 1", "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}})).await;
        let one = store.seen(&store.guest_buys(&[(&shirt, 3)], json!({})).await).await;
        let two = store.seen(&store.guest_buys(&[(&shirt, 3), (&sample, 1)], json!({})).await).await;
        assert_eq!((minor(&one["amounts"], "discount_minor"), minor(&two["amounts"], "discount_minor")), (100_000, 100_000));
    })
    .await
    .unwrap();
}

/// 50% off X, buy 2 get 1 on everything.
#[tokio::test]
async fn tang_mon_re_nhat_theo_gia_ban() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (x, y) = (store.goods("X", 100_000).await, store.goods("Y", 60_000).await);
        store.runs(json!({"title": "X nửa giá", "priority": 1, "include": [{"kind": "variant", "id": x}], "benefit": {"percent": "50"}})).await;
        store.runs(json!({"title": "Mua 2 tặng 1", "priority": 2, "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}})).await;
        let seen = store.seen(&store.guest_buys(&[(&x, 1), (&y, 2)], json!({})).await).await;
        assert_eq!(minor(&seen["amounts"], "discount_minor"), 110_000, "{}", seen["discounts"]);
    })
    .await
    .unwrap();
}

/// Buy A get G (50% of A, nothing declared) and buy A get H (declared `gift_at_cost`): the gifts on one A add up, whichever was created first.
#[tokio::test]
async fn qua_gia_von_khong_chong_len_qua_khac() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g, h) = (store.goods("A", 100_000).await, store.goods("G", 50_000).await, store.goods("H", 90_000).await);
        let plan = |title: &str, priority: i64, gift: &str| json!({"title": title, "priority": priority, "include": [{"kind": "variant", "id": a}], "gifts": [{"kind": "variant", "id": gift}],
            "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1}});
        let mut found = Vec::new();
        for (first, second) in [(1, 2), (2, 1)] {
            let plain = store.runs(plan("G", first, &g)).await;
            let cost = store.drafts(plan("H", second, &h)).await;
            let uri = format!("/promotions/programs/{cost}");
            ok(&store, "boss", "PUT", &format!("{uri}/legal"), Some(json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"}))).await;
            ok(&store, "boss", "POST", &format!("{uri}/activate"), None).await;
            let seen = store.seen(&store.guest_buys(&[(&a, 1), (&g, 1), (&h, 1)], json!({})).await).await;
            found.push(minor(&seen["amounts"], "discount_minor"));
            for made in [plain, cost] {
                ok(&store, "boss", "POST", &format!("/promotions/programs/{made}/end"), Some(json!({"reason": "other"}))).await;
            }
        }
        assert_eq!(found[0], found[1], "same goods, same programs: {found:?}");
    })
    .await
    .unwrap();
}
