//! Cùng chương trình khách hàng thường xuyên của `customers`: khuyến mại riêng cho một hạng, và điểm chỉ lấy phần chỗ mà khuyến mại để lại trong hạn mức của luật.

use super::*;

/// Lan tham gia, có 5.000 điểm (100 đ mỗi điểm); hạng Vàng từ 1 triệu. Trả (ID khách, ID hạng).
async fn club(store: &Store) -> (String, String) {
    let rules = json!({
        "starts_on": "2026-08-20", "name": "Hội bạn Ada", "terms": "Mua hàng thì có điểm.", "seller_name": "Cửa hàng Ví Dụ", "seller_address": "1 Đường Ví Dụ",
        "seller_phone": "0912 000 000", "area": "Toàn quốc", "earn_points": 1, "earn_per_minor": 10_000, "point_value_minor": 100,
        "tiers": [{"name": "Vàng", "threshold": 1_000_000}],
    });
    let made = ok(store, "host", "POST", "/customers/loyalty/versions", Some(rules)).await;
    let lan = id(&ok(store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await);
    ok(store, "lan", "POST", "/customers/me/membership", Some(json!({"agreed": true}))).await;
    let points = json!({"key": "k", "points": 5_000, "reason": "goodwill", "note": "x"});
    ok(store, "host", "POST", &format!("/customers/{lan}/points"), Some(points)).await;
    (lan, text(&made["tiers"][0]["tier_id"]))
}

async fn shop_with_host(test: &TestDatabase) -> Store {
    let extra = ["customers.loyalty.adjust", "customers.loyalty.manage"];
    let host: Vec<_> = everything().into_iter().chain(extra).collect();
    stock_up(people(builder(test)).user("host", 0x4057, &host).build().await.unwrap()).await
}

#[tokio::test]
async fn khuyen_mai_rieng_cho_mot_hang() {
    TestDatabase::run(async |test| {
        let store = shop_with_host(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (lan, gold) = club(&store).await;
        store.runs(json!({"title": "Riêng hạng Vàng", "group_ids": [gold]})).await;
        let off = async || {
            let own = json!({"customer_id": lan});
            minor(&store.tries(&[(&pan, 1)], own).await, "discount_minor")
        };
        assert_eq!(off().await, 0);
        let give = json!({"tier_id": gold, "until": "2026-08-25", "note": "x"});
        ok(&store, "host", "PUT", &format!("/customers/{lan}/tier"), Some(give)).await;
        assert_eq!(off().await, 10_000);
        let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
        assert_eq!(minor(&store.seen(&order).await["amounts"], "discount_minor"), 10_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// TT 39/2025/TT-BCT Điều 4 khoản 1: giá không xuống dưới một nửa, dù mấy khoản giảm cùng rơi vào một món.
#[tokio::test]
async fn diem_lay_phan_cho_con_lai() {
    TestDatabase::run(async |test| {
        let store = shop_with_host(test).await;
        let (pan, cup) = (store.goods("CHAO", 100_000).await, store.goods("COC", 60_000).await);
        club(&store).await;
        let benefit = json!({"kind": "percent", "percent": "30"});
        store.runs(json!({"title": "Chảo giảm 30%", "include": [{"kind": "variant", "id": pan}], "benefit": benefit})).await;
        for line in [&pan, &cup] {
            let body = json!({"variant_id": line, "quantity": 1});
            ok(&store, "lan", "POST", "/orders/cart/lines", Some(body)).await;
        }
        let ask = store.order("x", 0);
        let body = json!({"address": ask["address"], "shipping_method": store.delivery, "points": 5_000});
        let seen = ok(&store, "lan", "POST", "/orders/checkout/quote", Some(body)).await;
        // Chảo 100.000: đã giảm 30.000, còn chỗ 20.000. Cốc 60.000: 30.000.
        assert_eq!((&seen["points"]["used"], &seen["points"]["used_minor"]), (&json!(500), &json!(50_000)), "{seen}");
        assert_eq!(minor(&seen, "total_minor"), 160_000 - 30_000 - 50_000 + 30_000);
        let mut body = store.order("k1", minor(&seen, "total_minor"));
        body["points"] = json!(500);
        let order = ok(&store, "lan", "POST", "/orders/checkout", Some(body)).await["order"].clone();
        let shown = store.seen(&order).await;
        let halves: Vec<_> = shown["lines"].as_array().unwrap().iter().map(|line| minor(line, "total_minor")).take(2).collect();
        assert_eq!(halves, [50_000, 30_000], "{shown}");
        let sources: Vec<_> = shown["discounts"].as_array().unwrap().iter().map(|one| text(&one["source"])).collect();
        assert_eq!(sources, ["offer", "points"]);
        store.step(&order, "cancel").await;
        drain(&store).await;
        assert_eq!(ok(&store, "lan", "GET", "/customers/me/membership", None).await["points"], 5_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}
