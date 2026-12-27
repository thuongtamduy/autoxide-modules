//! Khai với pháp luật và loại trừ: đợt tập trung, hàng nằm trong combo, hàng tặng, phần vượt khi chỉ cảnh báo.
use super::*;

fn vs(ids: &[&str]) -> Value {
    ids.iter().map(|id| json!({"kind": "variant", "id": id})).collect()
}
async fn declared(store: &Store, change: Value, legal: Value) -> (String, Value) {
    let made = store.drafts(change).await;
    let uri = format!("/promotions/programs/{made}");
    ok(store, "boss", "PUT", &format!("{uri}/legal"), Some(legal)).await;
    let check = get(store, &format!("{uri}/check")).await;
    ok(store, "boss", "POST", &format!("{uri}/activate"), None).await;
    (made, check)
}

/// Khai khuyến mại tập trung mà chạy cả ngoài đợt: mức giảm tuỳ giá của hàng thì không so trước được, nên không cho bật. Chỉ chạy trong đợt thì được.
#[tokio::test]
async fn khai_dot_tap_trung_ma_chay_ngoai_dot() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g) = (store.goods("A", 100_000).await, store.goods("G", 100_000).await);
        store.clock().set(at("2027-01-04T03:00:00Z"));
        let gift = json!({"include": vs(&[&a]), "gifts": vs(&[&g]), "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1}});
        let amount = json!({"benefit": {"kind": "amount", "percent": null, "amount_minor": 80_000}});
        let steps = json!({"benefit": {"kind": "tiers", "percent": null, "tiers": [{"from_quantity": 2, "percent": "10"}, {"from_quantity": 3, "price_minor": 1_000}]}});
        let tenth = json!({"benefit": {"percent": "10"}});
        for (body, long) in [(gift, true), (amount, true), (steps, true), (tenth, false)] {
            for (ends, outside) in [("2027-03-01T00:00:00Z", long), ("2027-01-05T17:00:00Z", false)] {
                let mut body = body.clone();
                merge(&mut body, json!({"starts_at": "2027-01-04T00:00:00Z", "ends_at": ends}));
                let made = store.drafts(body).await;
                let uri = format!("/promotions/programs/{made}");
                ok(&store, "boss", "PUT", &format!("{uri}/legal"), Some(json!({"exemption": "concentrated_period"}))).await;
                let check = get(&store, &format!("{uri}/check")).await;
                let codes: Vec<&Value> = check["findings"].as_array().unwrap().iter().map(|one| &one["code"]).collect();
                let expected = if outside { vec![json!("outside_periods")] } else { Vec::new() };
                assert_eq!(codes, expected.iter().collect::<Vec<_>>(), "{ends} {check}");
                let (status, _) = call(&store, "boss", "POST", &format!("{uri}/activate"), None).await;
                assert_eq!(status.is_success(), !outside);
            }
        }
    })
    .await
    .unwrap();
}

/// Hàng cửa hàng loại trừ (cách đã ghi cho bia mạnh) mà bán trong một hộp quà: cũng không được giảm.
#[tokio::test]
async fn hang_loai_tru_nam_trong_combo() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (beer, beer_v) = store.goods_with("BEER", 100_000, json!({})).await;
        let cup = store.goods("CUP", 100_000).await;
        let body = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Set"}], "variants": [{"sku": "SET", "price": {"amount_minor": 180_000}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let set = id(&made["variants"][0]);
        let uri = format!("/catalog/products/{}", id(&made));
        ok(&store, "boss", "PUT", &format!("{uri}/variants/{set}/components"), Some(json!({"components": [{"variant_id": beer_v, "quantity": 1}, {"variant_id": cup, "quantity": 1}]}))).await;
        ok(&store, "boss", "POST", &format!("{uri}/put-on-sale"), None).await;
        store.runs(json!({"exclude": [{"kind": "product", "id": beer}]})).await;
        let order = store.guest_buys(&[(&beer_v, 1), (&set, 1)], json!({})).await;
        let seen = store.seen(&order).await;
        let parts: Vec<(String, i64)> = seen["lines"].as_array().unwrap().iter().flat_map(|l| l["parts"].as_array().unwrap().clone()).map(|p| (text(&p["sku"]), minor(&p, "discount_minor"))).collect();
        let on_beer: i64 = parts.iter().filter(|p| p.0 == "BEER").map(|p| p.1).sum();
        assert_eq!(on_beer, 0, "{parts:?}");
    }).await.unwrap();
}

/// Hàng tặng chính là hàng phải mua: chương trình đó không bao giờ chạy, nên không nhận.
#[tokio::test]
async fn hang_tang_la_hang_phai_mua() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        let body = json!({"program": plan(json!({"include": vs(&[&a]), "gifts": vs(&[&a]), "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}}))});
        let (status, answer) = call(&store, "boss", "POST", "/promotions/programs", Some(body)).await;
        assert_eq!((status.as_u16(), &answer["errors"][0]["code"]), (422, &json!("same_goods")), "{answer}");
    })
    .await
    .unwrap();
}

/// Chỉ cảnh báo: quà khai giá vốn cạnh quà thường thì phần vượt không tuỳ chương trình nào đứng trước.
#[tokio::test]
async fn canh_bao_hai_loai_qua() {
    TestDatabase::run(async |test| {
        let store = stock_up(people(builder(test).setting("APP_PROMOTIONS_LIMIT_MODE", "warn")).build().await.unwrap()).await;
        let (a, g, h) = (store.goods("A", 100_000).await, store.goods("G", 50_000).await, store.goods("H", 90_000).await);
        let gift = |t: &str, p: i64, g: &str| json!({"title": t, "priority": p, "include": vs(&[&a]), "gifts": vs(&[g]), "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1}});
        let mut said = Vec::new();
        for (one, two) in [(1, 2), (2, 1)] {
            let plain = store.runs(gift("G", one, &g)).await;
            let (cost, _) = declared(&store, gift("H", two, &h), json!({"exemption": "gift_at_cost", "exemption_reference": "HD"})).await;
            let t = store.tries(&[(&a, 1), (&g, 1), (&h, 1)], json!({})).await;
            said.push(t["steps"].as_array().unwrap().iter().map(|s| (minor(s, "amount_minor"), minor(s, "above_legal_limit_minor"))).collect::<Vec<_>>());
            for made in [plain, cost] {
                ok(&store, "boss", "POST", &format!("/promotions/programs/{made}/end"), Some(json!({"reason": "other"}))).await;
            }
        }
        let over: Vec<i64> = said.iter().map(|one| one.iter().map(|x| x.1).sum()).collect();
        assert_eq!(over[0], over[1], "{said:?}");
    }).await.unwrap();
}

/// Nửa giá của một giá lẻ: lệch một đồng vì làm tròn thì không gọi là vượt hạn mức, và không nói với người mua là đã chạm hạn mức.
#[tokio::test]
async fn nua_gia_cua_gia_le() {
    TestDatabase::run(async |test| {
        let store = stock_up(
            people(builder(test).setting("APP_PROMOTIONS_LIMIT_MODE", "warn"))
                .build()
                .await
                .unwrap(),
        )
        .await;
        let a = store.goods("A", 99_999).await;
        store.runs(json!({"benefit": {"percent": "50"}})).await;
        let t = store.tries(&[(&a, 1)], json!({})).await;
        assert_eq!(minor(&t["steps"][0], "above_legal_limit_minor"), 0);
    })
    .await
    .unwrap();
}
