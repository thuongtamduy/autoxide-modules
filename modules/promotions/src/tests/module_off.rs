//! Module bị tắt trên máy chủ một thời gian giữa vòng đời của đơn rồi bật lại: event lúc đó lỡ hết, sổ phải tự khớp lại.
use super::privacy::Stub;
use super::*;

/// Mở lại trên cùng database; `on`: module này có bật không.
async fn reopened(test: &TestDatabase, on: bool) -> TestApp {
    let base = TestApp::builder(test).setting("APP_CATALOG_LAW_PACK", "none");
    let app = if on {
        with_module(depended(base))
    } else {
        // Có module đang TẮT thì kernel kiểm đủ phụ thuộc: module của core chỉ cần có tên.
        let core = base.module(Stub("auth")).module(Stub("address")).module(Stub("mail"));
        depended(core).module_turned_off(crate::module())
    };
    people(app).build().await.unwrap()
}

/// Lần đặt hỏng vì thiếu hàng trả lượt; rồi ba đơn, tắt module mới giao, trả hàng, huỷ, gọi lại lệnh cũ, bán đơn mới; bật lại thì chỉ lượt của đơn đã huỷ được trả.
#[tokio::test]
async fn ca_vong_doi_don_luc_tat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({"max_uses": 3})).await;
        let ship = json!({"max_uses": 3, "benefit": {"kind": "shipping_percent", "percent": "50"}});
        let (ship, _) = store.runs_with_code("NUAPHI", ship, json!({"max_uses": 3})).await;
        let org = root(&store).as_uuid();
        let delivery = store.delivery.clone();
        let body = |key: &str, count: i64, codes: Value| {
            json!({"key": key, "org_id": org, "name": "A", "phone": "0912345678", "shipping_method": delivery, "discount_codes": codes,
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": count}],
                "payment_method": "cod"})
        };
        let coded = || json!(["NUAPHI"]);
        let used = async |app: &TestApp| {
            (counted(app, &program).await.0, counted(app, &ship).await.0)
        };
        let (status, answer) = call(&store, "boss", "POST", "/orders", Some(body("thieu", 5_000, coded()))).await;
        assert!(status.as_u16() >= 400, "{answer}");
        assert_eq!(used(&store).await, (0, 0), "lượt của lần đặt hỏng bị kẹt");
        let mut made = Vec::new();
        for key in ["1", "2", "3"] {
            made.push(id(&ok(&store, "boss", "POST", "/orders", Some(body(key, 1, coded()))).await));
        }
        assert_eq!(used(&store).await, (3, 3));
        drain(&store).await;
        drop(store);

        let app = reopened(test, false).await;
        assert_eq!(call(&app, "boss", "GET", "/promotions/programs", None).await.0.as_u16(), 404);
        for step in ["confirm", "ship", "deliver"] {
            ok(&app, "boss", "POST", &format!("/orders/{}/{step}", made[0]), Some(json!({}))).await;
        }
        let seen = get(&app, &format!("/orders/{}", made[0])).await;
        let part = &seen["lines"][0]["parts"][0]["id"];
        let back = json!({"order_id": made[0], "key": "r", "reason": "damaged", "lines": [{"part_id": part, "quantity": 1}]});
        let back = id(&ok(&app, "boss", "POST", "/orders/returns", Some(back)).await);
        ok(&app, "boss", "POST", &format!("/orders/returns/{back}/approve"), Some(json!({}))).await;
        ok(&app, "boss", "POST", &format!("/orders/{}/cancel", made[1]), Some(json!({"reason": "other"}))).await;
        // Gọi lại lệnh nhập đơn cũ: vẫn là đơn cũ, không phải lỗi mã.
        let again = ok(&app, "boss", "POST", "/orders", Some(body("3", 1, coded()))).await;
        assert_eq!(id(&again), made[2]);
        // Đơn mới: không ai nhận mã thì nói ra, không lặng lẽ bỏ; không gõ mã thì bán đúng giá.
        refused(&app, "boss", "POST", "/orders", Some(body("4", 1, coded())), (409, "orders.no_discount_codes")).await;
        let plain = ok(&app, "boss", "POST", "/orders", Some(body("5", 1, json!([])))).await;
        let plain = get(&app, &format!("/orders/{}", id(&plain))).await;
        let sums = ["discount_minor", "shipping_minor", "total_minor"].map(|name| minor(&plain["amounts"], name));
        assert_eq!(sums, [0, 30_000, 130_000]);
        pass(&app, Duration::from_hours(3)).await;
        drop(app);

        let app = reopened(test, true).await;
        assert_eq!(used(&app).await, (3, 3));
        // Core thấy module lỡ event thì tự xếp `CatchUp`.
        drain(&app).await;
        assert_eq!(used(&app).await, (2, 2), "lượt của đơn huỷ lúc module tắt phải về");
        assert_eq!(audit_tenant(&app.default_tenant()).await, 4);
    })
    .await
    .unwrap();
}

/// Hồ sơ khách bị gộp, bị xoá lúc module tắt: bật lại thì giới hạn mỗi người vẫn đúng.
#[tokio::test]
async fn ho_so_doi_luc_tat() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).build().await.unwrap();
        app.clock().set(at(OPENING));
        let org = root(&app).as_uuid();
        settle_in(&app, org, json!({})).await;
        let (_, goods) = goods_at(&app, "DV", 100_000, None, json!({"kind": "service"})).await;
        runs_at(&app, org, json!({"max_uses_per_buyer": 1})).await;
        let mut people = Vec::new();
        for name in ["mot", "hai", "ba"] {
            let body = json!({"org_id": org, "name": name, "email": format!("{name}@example.com")});
            people.push(id(&ok(&app, "boss", "POST", "/customers", Some(body)).await));
        }
        let sells = async |app: &TestApp, key: &str, customer: &str| {
            let body = json!({"key": key, "org_id": org, "customer_id": customer, "phone": "0912345678",
                "lines": [{"variant_id": goods, "quantity": 1}], "payment_method": "cod"});
            let made = ok(app, "boss", "POST", "/orders", Some(body)).await;
            get(app, &format!("/orders/{}", id(&made))).await
        };
        let first = sells(&app, "1", &people[0]).await;
        let third = sells(&app, "3", &people[2]).await;
        assert_eq!(minor(&first["amounts"], "discount_minor"), 10_000);
        drain(&app).await;
        drop(app);

        let app = reopened(test, false).await;
        let merge = json!({"source_id": people[0], "source_version": "*"});
        ok(&app, "boss", "POST", &format!("/customers/{}/merge", people[1]), Some(merge)).await;
        ok(&app, "boss", "DELETE", &format!("/customers/{}", people[2]), None).await;
        let cancel = Some(json!({"reason": "other"}));
        ok(&app, "boss", "POST", &format!("/orders/{}/cancel", id(&third)), cancel).await;
        drain(&app).await;
        drop(app);

        let app = reopened(test, true).await;
        let tenant = app.default_tenant();
        drain(&app).await;
        assert_eq!(audit_tenant(&tenant).await, 1);
        let read = tenant.db().read_latest();
        let of = |customer: &str| Use::CUSTOMER_ID.eq(Some(uuid(customer)));
        assert_eq!(read.find::<Use>().filter(of(&people[0])).count().await.unwrap(), 0);
        assert_eq!(read.find::<Use>().filter(of(&people[1])).count().await.unwrap(), 1);
        let again = sells(&app, "2", &people[1]).await;
        assert_eq!(minor(&again["amounts"], "discount_minor"), 0, "gộp hồ sơ không cho thêm lượt");
    })
    .await
    .unwrap();
}
