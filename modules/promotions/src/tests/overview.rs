//! Ô tìm kiếm chung và số liệu tổng quan, đúng phạm vi: cửa hàng thấy số của nơi bán mình.

use autoxide_kernel::access::Scope;

use super::*;

/// (số đơn, tiền đã giảm, doanh thu) bảy ngày qua, như `who` thấy.
async fn figures(app: &TestApp, who: &str) -> (i64, i64, i64) {
    let body = call(app, who, "GET", "/kernel/figures?limit=100", None).await.1;
    let all = body["data"].as_array().unwrap().clone();
    let of = |wanted: &str| {
        let one = all.iter().find(|one| one["id"] == wanted).unwrap_or_else(|| panic!("{body}"));
        assert_eq!(one["available"], true, "{one}");
        one.clone()
    };
    let money = |wanted: &str| {
        let one = of(wanted);
        let first = one["amounts"].as_array().and_then(|all| all.first().cloned());
        first.map_or(0, |first| first["amount_minor"].as_i64().unwrap_or_else(|| panic!("{one}")))
    };
    let count = of("promotions.orders_7_days")["count"].as_i64().unwrap();
    (count, money("promotions.discounts_7_days"), money("promotions.revenue_7_days"))
}

#[tokio::test]
async fn so_lieu_bay_ngay() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let read = [("promotions.read", Scope::Subtree)];
        let app = builder(test)
            .user("boss", BOSS, &everything())
            .member("north", 0x1, tree.a, &read)
            .build()
            .await
            .unwrap();
        app.clock().set(at(OPENING));
        let tree = tree.plant(&app.default_tenant()).await;
        settle_in(&app, tree.root.as_uuid(), json!({})).await;
        let (_, goods) = goods_at(&app, "DV", 100_000, None, json!({"kind": "service"})).await;
        runs_at(&app, tree.root.as_uuid(), json!({})).await;
        let sell = async |key: &str, org: OrgId| {
            let body = json!({"key": key, "org_id": org.as_uuid(), "name": "Ada Example", "phone": "0912345678", "lines": [{"variant_id": goods, "quantity": 1}], "payment_method": "cod"});
            ok(&app, "boss", "POST", "/orders", Some(body)).await
        };
        assert_eq!(figures(&app, "boss").await, (0, 0, 0));
        sell("1", tree.a1).await;
        let gone = sell("2", tree.a).await;
        sell("3", tree.b).await;
        assert_eq!(figures(&app, "boss").await, (3, 30_000, 270_000));
        // Chương trình của nút trên, đơn của cửa hàng mình.
        assert_eq!(figures(&app, "north").await, (2, 20_000, 180_000));
        ok(&app, "boss", "POST", &format!("/orders/{}/cancel", id(&gone)), Some(json!({"reason": "other"}))).await;
        drain(&app).await;
        assert_eq!(figures(&app, "north").await, (1, 10_000, 90_000));
        app.clock().advance(Duration::from_days(7) + Duration::from_secs(1));
        assert_eq!(figures(&app, "north").await, (0, 0, 0));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tim_chuong_trinh() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let summer = store.runs(json!({"name": "Mùa hè rực rỡ", "title": "Giảm giá đồ bơi"})).await;
        store.runs(json!({"name": "Khác"})).await;
        let found = async |who: &str, q: &str| -> Vec<String> {
            let body =
                call(&store, who, "GET", &format!("/kernel/find?limit=20&q={q}"), None).await.1;
            let groups = body["data"]["groups"].as_array().unwrap().iter();
            let own = groups.filter(|group| group["kind"] == "promotions.program");
            own.flat_map(|group| group["items"].as_array().unwrap().clone())
                .map(|item| text(&item["id"]))
                .collect()
        };
        assert_eq!(found("boss", "mua%20he").await, std::slice::from_ref(&summer));
        assert_eq!(found("reader", "do%20boi").await, [summer]);
        assert_eq!(found("nobody", "mua%20he").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}
