//! Quà khai theo giá vốn (Thông tư 39/2025 Điều 3 khoản 3): `inventory` biết giá vốn thì lời khai được kiểm, và giá vốn không ra khỏi phép tính.
use autoxide_testkit::FakePlans;

use super::*;

fn only(ids: &[&str]) -> Value {
    ids.iter().map(|id| json!({"kind": "variant", "id": id})).collect()
}

/// Hàng giá `price` đang có `count` cái trong kho `house`, mỗi cái nhập giá `cost` chưa thuế; trả ID biến thể.
async fn costing(app: &TestApp, house: &str, sku: &str, price: i64, cost: i64) -> String {
    let (_, variant) = goods_at(app, sku, price, None, json!({})).await;
    let body = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase",
        "lines": [{"variant_id": variant, "quantity": 100, "unit_cost": {"amount_minor": cost, "currency": "VND"}}]});
    ok(app, "boss", "POST", "/inventory/movements", Some(body)).await;
    variant
}

/// "Mua 1 `bought` tặng 1 `given`", khai theo giá vốn, đã bật.
async fn declares(app: &TestApp, org: Uuid, bought: &str, given: &str) -> String {
    let change = json!({"include": only(&[bought]), "gifts": only(&[given]),
        "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1}});
    let body = json!({"org_id": org, "program": plan(change)});
    let made = id(&ok(app, "boss", "POST", "/promotions/programs", Some(body)).await);
    let uri = format!("/promotions/programs/{made}");
    let legal = json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"});
    ok(app, "boss", "PUT", &format!("{uri}/legal"), Some(legal)).await;
    ok(app, "boss", "POST", &format!("{uri}/activate"), None).await;
    made
}

/// Hàng mua giá 100.000 nên hạn mức là 50.000. Quà bán 90.000, thuế 8%: nhập 46.296 thì đã trả 50.000 (làm tròn lên), vừa đúng; nhập 46.297 thì quá, nên món đó chỉ còn được GIẢM GIÁ, nhiều nhất một nửa.
#[tokio::test]
async fn gia_von_that_quyet_dinh_loi_khai_co_dung_khong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        let within = costing(&store, &store.house, "VUA", 90_000, 46_296).await;
        let beyond = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        // Kho mua hớ, còn giá đang bán thì trong hạn mức: luật cho lấy giá thị trường.
        let cheap = costing(&store, &store.house, "RE", 45_000, 80_000).await;
        for (given, off, lowered) in [
            (&within, 90_000, json!([])),
            (&beyond, 45_000, json!(["legal_cap"])),
            (&cheap, 45_000, json!([])),
        ] {
            let program = declares(&store, root(&store).as_uuid(), &a, given).await;
            let trial = store.tries(&[(&a, 1), (given, 1)], json!({})).await;
            assert_eq!(minor(&trial, "discount_minor"), off, "{trial}");
            assert_eq!(trial["steps"][0]["lowered_by"], lowered, "{trial}");
            let cart = store.guest_cart(&[(&a, 1), (given, 1)]).await;
            let quote = store.quote("", Some(&cart), json!({})).await;
            assert_eq!(minor(&quote, "discount_minor"), off, "{quote}");
            // Giá vốn, và mọi số tính từ nó, không ra tới người mua hay nhân viên khuyến mại.
            for secret in ["46296", "46297", "50001", "46.29", "50.001", "86400"] {
                let said = format!("{quote}{trial}");
                assert!(!said.contains(secret), "{secret}: {said}");
            }
            ok(
                &store,
                "boss",
                "POST",
                &format!("/promotions/programs/{program}/end"),
                Some(json!({"reason": "other"})),
            )
            .await;
        }
    })
    .await
    .unwrap();
}

/// Cửa hàng chọn chỉ cảnh báo: phần vượt nói theo giá đang bán.
#[tokio::test]
async fn chi_canh_bao_thi_noi_phan_vuot_theo_gia_ban() {
    TestDatabase::run(async |test| {
        let app = people(builder(test).setting("APP_PROMOTIONS_LIMIT_MODE", "warn"));
        let store = stock_up(app.build().await.unwrap()).await;
        let a = store.goods("A", 100_000).await;
        let beyond = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        declares(&store, root(&store).as_uuid(), &a, &beyond).await;
        let trial = store.tries(&[(&a, 1), (&beyond, 1)], json!({})).await;
        assert_eq!(minor(&trial, "discount_minor"), 90_000);
        assert_eq!(minor(&trial["steps"][0], "above_legal_limit_minor"), 40_000, "{trial}");
    })
    .await
    .unwrap();
}

/// Không ai ghi giá vốn: theo lời khai của cửa hàng.
#[tokio::test]
async fn khong_biet_gia_von_thi_theo_loi_khai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g) = (store.goods("A", 100_000).await, store.goods("G", 90_000).await);
        declares(&store, root(&store).as_uuid(), &a, &g).await;
        let trial = store.tries(&[(&a, 1), (&g, 1)], json!({})).await;
        assert_eq!(minor(&trial, "discount_minor"), 90_000, "{trial}");
        // Ghi giá vốn vào là áp ngay ở lần hỏi sau.
        let cost = json!({"warehouse_id": store.house, "currency": "VND", "lines": [{"variant_id": g, "unit_cost_minor": 60_000}]});
        ok(&store, "boss", "POST", "/inventory/costs", Some(cost)).await;
        let trial = store.tries(&[(&a, 1), (&g, 1)], json!({})).await;
        assert_eq!(minor(&trial, "discount_minor"), 45_000, "{trial}");
    })
    .await
    .unwrap();
}

/// Gói của khách không gồm `inventory`: như không có module đó. Có lại thì kiểm lại.
#[tokio::test]
async fn goi_khong_co_kho_thi_theo_loi_khai() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let app = builder(test).tenant("acme").plans(&plans);
        let app = app.user_in("acme", "boss", BOSS, &everything()).build().await.unwrap();
        let tenant = app.tenant("acme").await.unwrap();
        let org = root_of(tenant.id()).as_uuid();
        let store = stock_up_at(app, org).await;
        let a = store.goods("A", 100_000).await;
        let beyond = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        declares(&store, org, &a, &beyond).await;
        let off = async || {
            let lines =
                json!([{"variant_id": a, "quantity": 1}, {"variant_id": beyond, "quantity": 1}]);
            let body = json!({"org_id": org, "lines": lines});
            minor(
                &ok(&store, "boss", "POST", "/promotions/evaluate", Some(body)).await,
                "discount_minor",
            )
        };
        assert_eq!(off().await, 45_000);
        plans
            .set_modules(tenant.id(), &["content", "catalog", "customers", "orders", "promotions"]);
        assert_eq!(off().await, 90_000);
        plans.set_modules(
            tenant.id(),
            &["content", "catalog", "customers", "inventory", "orders", "promotions"],
        );
        assert_eq!(off().await, 45_000);
    })
    .await
    .unwrap();
}
