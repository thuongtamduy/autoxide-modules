//! Gói của khách thuê bỏ `customers`: người mua không được chào và không tiêu được điểm, không có giá hạng; đơn đã trả bằng điểm vẫn hoàn đúng.

use autoxide_testkit::FakePlans;

use super::*;

#[tokio::test]
async fn goi_khong_co_customers() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let app = builder(test).tenant("acme").plans(&plans);
        let app = app.user_in("acme", "boss", BOSS, &everything());
        let app = app.user_in("acme", "host", 0x4057, &host()).user_in("acme", "lan", LAN, &[]);
        let app = app.build().await.unwrap();
        let tenant = app.tenant("acme").await.unwrap();
        let store = stock_up_at(app, root_of(tenant.id()).as_uuid()).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let list = json!({"name": "Vàng", "org_id": root_of(tenant.id()).as_uuid()});
        let list = ok(&store, "boss", "POST", "/catalog/price-lists", Some(list)).await;
        let price = json!({"price_list_id": list["id"], "tax_included": true, "items": [{"variant_id": pan, "amount_minor": 95_000}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(price)).await;
        let mut rules = rules("2026-12-20");
        rules["tiers"] =
            json!([{"name": "Vàng", "threshold": 9_000_000, "price_list_id": list["id"]}]);
        let rules = ok(&store, "host", "POST", "/customers/loyalty/versions", Some(rules)).await;
        let lan = joins(&store, "lan", 100).await;
        let paid = buys(&store, "lan", &[(&pan, 1)], 50).await;
        assert_eq!(points(&store, "host", &lan).await, 50);
        let gold = json!({"tier_id": rules["tiers"][0]["tier_id"], "until": "2027-01-31", "note": "x"});
        ok(&store, "host", "PUT", &format!("/customers/{lan}/tier"), Some(gold)).await;
        fills(&store, "lan", &[(&pan, 1)]).await;
        let seen = quote(&store, "lan", 20).await;
        assert_eq!((minor(&seen, "goods_minor"), &seen["points"]["used"]), (95_000, &json!(20)));

        plans.set_modules(tenant.id(), &["content", "catalog", "inventory", "orders"]);
        let seen = quote(&store, "lan", 20).await;
        assert_eq!(minor(&seen, "goods_minor"), 100_000, "giá chung");
        assert_eq!((&seen["points"], &seen["discounts"]), (&Value::Null, &json!([])), "{seen}");
        let mut body = store.order("k", minor(&seen, "total_minor"));
        body["points"] = json!(20);
        let uri = "/orders/checkout";
        refused(
            &store,
            "lan",
            "POST",
            uri,
            Some(body.clone()),
            (409, "customers.points_not_usable"),
        )
        .await;
        body["points"] = json!(0);
        ok(&store, "lan", "POST", uri, Some(body)).await;
        store.step(&paid, "cancel").await;
        drain(&store).await;

        plans.set_modules(tenant.id(), &["content", "catalog", "customers", "inventory", "orders"]);
        drain(&store).await;
        assert_eq!(points(&store, "host", &lan).await, 100, "điểm của đơn huỷ đã về");
        audit_tenant(&store, &tenant).await;
    })
    .await
    .unwrap();
}
