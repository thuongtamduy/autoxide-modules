//! Phản ví dụ của người kiểm độc lập: điểm đi cùng khuyến mại THẬT, giá tạm thời, giá sỉ chưa thuế, combo, quà 0 đồng; trả từng cái theo thứ tự bừa.

use super::*;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

async fn points(store: &Store, who: &str) -> i64 {
    minor(&ok(store, who, "GET", "/customers/me/membership", None).await, "points")
}

async fn runs_all(test: &TestDatabase, seed: u64, wholesale: bool, rounds: usize) {
    let mut dice = Dice(seed);
    let extra = ["customers.loyalty.adjust", "customers.loyalty.manage"];
    let host: Vec<_> = everything().into_iter().chain(extra).collect();
    let store =
        stock_up(people(builder(test)).user("host", 0x4057, &host).build().await.unwrap()).await;
    let pan = store.goods("CHAO", 99_990).await;
    let cup = store.goods("COC", 54_321).await;
    let hat = store.goods("MU", 77_777).await;
    let set = {
        let body = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Bộ"}], "variants": [{"sku": "BO", "price": {"amount_minor": 120_001}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let (uri, set) = (format!("/catalog/products/{}", id(&made)), id(&made["variants"][0]));
        let inside = json!({"components": [{"variant_id": pan, "quantity": 1}, {"variant_id": cup, "quantity": 2}]});
        ok(&store, "boss", "PUT", &format!("{uri}/variants/{set}/components"), Some(inside)).await;
        ok(&store, "boss", "POST", &format!("{uri}/put-on-sale"), None).await;
        set
    };
    let normal: BTreeMap<String, i64> = [
        (pan.clone(), 99_990),
        (cup.clone(), 54_321),
        (hat.clone(), 77_777),
        (set.clone(), 120_001),
    ]
    .into();
    let rules = json!({
        "starts_on": "2026-08-20", "name": "Hội bạn Ada", "terms": "x", "seller_name": "Cửa hàng Ví Dụ", "seller_address": "1 Đường Ví Dụ",
        "seller_phone": "0912 000 000", "area": "Toàn quốc", "ends_on": "2035-12-31", "earn_points": 1, "earn_per_minor": 10_000, "point_value_minor": 7,
        "expiry_months": 12, "tiers": [],
    });
    ok(&store, "host", "POST", "/customers/loyalty/versions", Some(rules)).await;
    let mut members = Vec::new();
    for who in ["lan", "minh"] {
        let me = id(&ok(&store, who, "PATCH", "/customers/me", Some(json!({"name": who}))).await);
        ok(&store, who, "POST", "/customers/me/membership", Some(json!({"agreed": true, "birth_date": "1990-01-01", "identity_number": "001090000123"}))).await;
        members.push(me);
    }
    let give = json!({"key": "k", "points": 1_000_000, "reason": "goodwill", "note": "x"});
    ok(&store, "host", "POST", &format!("/customers/{}/points", members[0]), Some(give)).await;
    if wholesale {
        let list = ok(
            &store,
            "boss",
            "POST",
            "/catalog/price-lists",
            Some(json!({"name": "Sỉ", "org_id": root(&store).as_uuid()})),
        )
        .await;
        let price = json!({"price_list_id": list["id"], "tax_included": false, "items": [{"variant_id": pan, "amount_minor": 70_003}, {"variant_id": hat, "amount_minor": 60_001}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(price)).await;
        let group = ok(&store, "boss", "POST", "/customers/groups", Some(json!({"name": "Sỉ", "price_list_id": list["id"], "org_id": root(&store).as_uuid()}))).await;
        let uri = format!("/customers/groups/{}/members", id(&group));
        ok(&store, "boss", "POST", &uri, Some(json!({"add": members}))).await;
    }
    store.clock().advance(Duration::from_mins(5));
    let sale = json!({"org_id": root(&store).as_uuid(), "ends_at": "2026-08-31T00:00:00Z", "items": [{"variant_id": pan, "amount_minor": 61_111}, {"variant_id": set, "amount_minor": 90_001}]});
    ok(&store, "boss", "POST", "/catalog/price-changes", Some(sale)).await;
    store.clock().advance(Duration::from_mins(5));
    drain(&store).await;
    store.runs(json!({"title": "Cốc 33%", "include": [{"kind": "variant", "id": cup}], "benefit": {"percent": "33"}})).await;
    store.runs(json!({"title": "Bộ 12%", "include": [{"kind": "variant", "id": set}], "benefit": {"percent": "12"}})).await;
    let gift = json!({"title": "Mua mũ tặng cốc", "include": [{"kind": "variant", "id": hat}], "gifts": [{"kind": "variant", "id": cup}],
        "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}});
    store.runs(gift).await;
    let (mut tight, mut paid) = (0, 0);
    for round in 0..rounds {
        let mut lines: Vec<(&str, i64)> = Vec::new();
        for one in [&pan, &cup, &hat, &set] {
            let count = i64::try_from(dice.roll(5)).unwrap();
            if count > 0 {
                lines.push((one, count));
            }
        }
        if lines.is_empty() {
            continue;
        }
        // Cùng giỏ, `minh` mua không dùng điểm: để biết điểm đã bớt bao nhiêu ở từng dòng.
        let plain = store.buys("minh", &lines, json!({})).await;
        let before = points(&store, "lan").await;
        store.fills("lan", &lines).await;
        let ask = store.order("x", 0);
        let mut body = json!({"address": ask["address"], "shipping_method": store.delivery, "points": 999_999});
        let seen = ok(&store, "lan", "POST", "/orders/checkout/quote", Some(body.clone())).await;
        let most = minor(&seen["points"], "used");
        let used = match dice.roll(3) {
            0 => i64::try_from(dice.roll(u64::try_from(most).unwrap() + 1)).unwrap(),
            _ => most,
        };
        body["points"] = json!(used);
        let seen = ok(&store, "lan", "POST", "/orders/checkout/quote", Some(body)).await;
        let mut ask = store.order(&format!("lan-{round}"), minor(&seen, "total_minor"));
        ask["points"] = json!(used);
        // Một điểm nữa thì bị từ chối.
        if used == most {
            let mut more = ask.clone();
            more["points"] = json!(most + 1);
            more["checkout_key"] = json!(format!("more-{round}"));
            refused(
                &store,
                "lan",
                "POST",
                "/orders/checkout",
                Some(more),
                (409, "customers.points_not_usable"),
            )
            .await;
        }
        let order =
            ok(&store, "lan", "POST", "/orders/checkout", Some(ask.clone())).await["order"].clone();
        assert_eq!(
            ok(&store, "lan", "POST", "/orders/checkout", Some(ask)).await["order"]["id"],
            order["id"]
        );
        assert_eq!(points(&store, "lan").await, before - used, "round {round}");
        let (shown, other) = (store.seen(&order).await, store.seen(&plain).await);
        let mut off = 0;
        for (mine, theirs) in
            shown["lines"].as_array().unwrap().iter().zip(other["lines"].as_array().unwrap())
        {
            let Some(variant) = mine["variant_id"].as_str() else { continue };
            let by_points = minor(theirs, "total_minor") - minor(mine, "total_minor");
            assert!(by_points >= 0);
            off += by_points;
            let listed = normal[variant] * minor(mine, "quantity");
            // Khách sỉ: giá thường của họ là giá sỉ cộng thuế.
            let listed = match (wholesale, variant) {
                (true, one) if one == pan => listed.min(75_604 * minor(mine, "quantity")),
                (true, one) if one == hat => listed.min(64_802 * minor(mine, "quantity")),
                _ => listed,
            };
            if by_points > 0 {
                assert!(minor(mine, "total_minor") * 2 + 2 >= listed, "round {round}: {mine}");
                tight += usize::from(minor(mine, "total_minor") * 2 <= listed + 40);
            }
            let (net, tax) = (minor(mine, "net_minor"), minor(mine, "tax_minor"));
            assert_eq!(net + tax, minor(mine, "total_minor"));
        }
        assert_eq!(off, used * 7, "round {round}");
        paid += used;
        let sum: i64 =
            shown["lines"].as_array().unwrap().iter().map(|one| minor(one, "total_minor")).sum();
        assert_eq!(sum + 30_000, minor(&shown["amounts"], "total_minor"));
        store.step(&plain, "cancel").await;
        if dice.roll(4) == 0 {
            store.step(&order, "cancel").await;
            assert_eq!(points(&store, "lan").await, before, "round {round}: cancelled");
            continue;
        }
        for what in ["confirm", "ship", "deliver"] {
            store.step(&order, what).await;
        }
        let pays = async || {
            let due = minor(&store.seen(&order).await["amounts"], "due_minor");
            if due > 0 {
                let body = json!({"key": Uuid::now_v7(), "method": "bank_transfer", "amount_minor": due, "reference": format!("GD{}", Uuid::now_v7().simple())});
                ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(body))
                    .await;
            }
        };
        let early = dice.roll(2) == 0;
        if !early {
            pays().await;
            store.step(&order, "complete").await;
        }
        // Trả từng cái, bừa; hoàn tất ở giữa.
        let mut left: Vec<(String, i64)> = Vec::new();
        for line in store.seen(&order).await["lines"].as_array().unwrap() {
            if line["variant_id"].is_null() {
                continue;
            }
            for part in line["parts"].as_array().unwrap() {
                left.push((id(part), minor(part, "quantity")));
            }
        }
        let mut turn = 0;
        while !left.is_empty() {
            let at = usize::try_from(dice.roll(u64::try_from(left.len()).unwrap())).unwrap();
            let count = 1 + i64::try_from(dice.roll(u64::try_from(left[at].1).unwrap())).unwrap();
            let body = json!({"order_id": order["id"], "key": Uuid::now_v7(), "reason": "defective", "lines": [{"part_id": left[at].0, "quantity": count}]});
            let back = id(&ok(&store, "boss", "POST", "/orders/returns", Some(body)).await);
            ok(
                &store,
                "boss",
                "POST",
                &format!("/orders/returns/{back}/receive"),
                Some(json!({"refund_shipping": false})),
            )
            .await;
            drain(&store).await;
            left[at].1 -= count;
            if left[at].1 == 0 {
                left.remove(at);
            }
            turn += 1;
            if early && turn == 1 {
                pays().await;
                store.step(&order, "complete").await;
            }
            let now = points(&store, "lan").await;
            assert!((before - used..=before + 200).contains(&now), "round {round}");
        }
        assert_eq!(points(&store, "lan").await, before, "round {round}: everything came back");
    }
    // Kịch bản có thật sự trả bằng điểm, và có dòng chạm sát hạn mức.
    assert!(tight > 0 && paid > 0, "{tight} {paid}");
    audit(&store).await;
}

#[tokio::test]
async fn cung_khuyen_mai_that() {
    TestDatabase::run(async |test| runs_all(test, 0x9e37_79b9_7f4a_7c15, false, 10).await)
        .await
        .unwrap();
}

#[tokio::test]
async fn cung_khuyen_mai_that_khach_si() {
    TestDatabase::run(async |test| runs_all(test, 0x2545_f491_4f6c_dd1d, true, 10).await)
        .await
        .unwrap();
}
