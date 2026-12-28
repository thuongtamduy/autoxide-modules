//! Phiên bản của đơn khi đồng hồ lùi, và khi nhiều việc trên một đơn cùng lúc trong lúc event đang được giao.

use super::*;

fn rules() -> Value {
    json!({
        "starts_on": "2026-12-20", "name": "Hội bạn Ada", "terms": "x", "seller_name": "Cửa hàng Ví Dụ", "seller_address": "1 Đường Ví Dụ",
        "seller_phone": "0912 000 000", "area": "Toàn quốc", "ends_on": "2035-12-31", "earn_points": 1, "earn_per_minor": 10_000, "point_value_minor": 100, "expiry_months": 12,
        "tiers": [],
    })
}

async fn club(test: &TestDatabase) -> (Store, String) {
    let more = ["customers.points.redeem", "customers.loyalty.adjust", "customers.loyalty.manage"];
    let host: Vec<_> = everything().into_iter().chain(more).collect();
    let store =
        stock_up(people(builder(test)).user("host", 0x4057, &host).build().await.unwrap()).await;
    ok(&store, "host", "POST", "/customers/loyalty/versions", Some(rules())).await;
    let lan = id(&ok(&store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await);
    ok(
        &store,
        "lan",
        "POST",
        "/customers/me/membership",
        Some(
            json!({"agreed": true, "birth_date": "1990-01-01", "identity_number": "001090000123"}),
        ),
    )
    .await;
    let body = json!({"key": "k", "points": 10_000, "reason": "goodwill", "note": "x"});
    ok(&store, "host", "POST", &format!("/customers/{lan}/points"), Some(body)).await;
    (store, lan)
}

async fn points(store: &Store) -> i64 {
    minor(&ok(store, "lan", "GET", "/customers/me/membership", None).await, "points")
}

async fn entered(store: &Store, lan: &str, lines: Value, points: i64) -> Value {
    let body = json!({"key": Uuid::now_v7(), "org_id": root(store).as_uuid(), "customer_id": lan, "name": "Lan", "phone": "0912 000 333",
        "lines": lines, "address": {"province_code": "01", "commune_code": "00004", "line": "5"},
        "shipping_method": store.delivery, "payment_method": "cod", "points": points});
    ok(store, "host", "POST", "/orders", Some(body)).await
}

async fn asks_back(store: &Store, order: &Value, line: usize, count: i64) -> String {
    let part = store.seen(order).await["lines"][line]["parts"][0]["id"].clone();
    let body = json!({"order_id": order["id"], "key": Uuid::now_v7(), "reason": "defective", "lines": [{"part_id": part, "quantity": count}]});
    id(&ok(store, "boss", "POST", "/orders/returns", Some(body)).await)
}

/// Đồng hồ máy chủ lùi một giờ giữa các lần đổi: phiên bản vẫn tăng, không tin nào bị coi là cũ.
#[tokio::test]
async fn dong_ho_lui() {
    TestDatabase::run(async |test| {
        let (store, lan) = club(test).await;
        let pan = store.goods("CHAO", 100_000, 99).await;
        let order = entered(&store, &lan, json!([{"variant_id": pan, "quantity": 4}]), 1_000).await;
        drain(&store).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let due = minor(&store.seen(&order).await["amounts"], "due_minor");
        store.pays(&order, due).await;
        store.step(&order, "complete").await;
        drain(&store).await;
        // 400.000 − 100.000 = 300.000 đ: 30 điểm.
        assert_eq!(points(&store).await, 9_000 + 30);
        for (at, expected) in
            [(1, 9_000 + 250 + 22), (2, 9_000 + 500 + 15), (3, 9_000 + 750 + 7), (4, 10_000)]
        {
            let now = Timestamp::now();
            store.clock().set(now - Duration::from_hours(1));
            let back = asks_back(&store, &order, 0, 1).await;
            ok(&store, "boss", "POST", &format!("/orders/returns/{back}/receive"), Some(json!({})))
                .await;
            drain(&store).await;
            assert_eq!(points(&store).await, expected, "return {at}");
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Trả hàng, đảo khoản tiền, ghi lại tiền, và hai nơi giao event, cùng lúc.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moi_viec_cung_luc() {
    TestDatabase::run(async |test| {
        let (store, lan) = club(test).await;
        let store = Arc::new(store);
        let pan = store.goods("CHAO", 100_000, 999).await;
        let mut expected = 10_000;
        for round in 0..5 {
            let order =
                entered(&store, &lan, json!([{"variant_id": pan, "quantity": 4}]), 400).await;
            store.steps(&order, &["confirm", "ship", "deliver"]).await;
            let due = minor(&store.seen(&order).await["amounts"], "due_minor");
            store.pays(&order, due).await;
            store.step(&order, "complete").await;
            let payment = text(&store.seen(&order).await["payments"][0]["id"]);
            let mut calls = vec![(
                format!("/orders/{}/payments/{payment}/reverse", id(&order)),
                json!({"note": "x"}),
            )];
            for _ in 0..2 {
                calls.push((
                    format!("/orders/returns/{}/receive", asks_back(&store, &order, 0, 1).await),
                    json!({}),
                ));
            }
            let mut tasks = Vec::new();
            for (uri, body) in calls {
                let (store, clock) = (store.clone(), store.clock().clone());
                tasks.push(tokio::spawn(async move {
                    clock
                        .run(async {
                            let (status, answer) =
                                call(&store, "boss", "POST", &uri, Some(body)).await;
                            assert!(status.is_success(), "{answer}");
                        })
                        .await;
                }));
            }
            for _ in 0..3 {
                let (store, clock) = (store.clone(), store.clock().clone());
                tasks.push(tokio::spawn(async move {
                    clock
                        .run(async {
                            for _ in 0..12 {
                                store.deliver_events().await.unwrap();
                                store.run_jobs().await.unwrap();
                            }
                        })
                        .await;
                }));
            }
            for task in tasks {
                task.await.unwrap();
            }
            drain(&store).await;
            // Tiền đã đảo: chưa tích; hai cái về: nửa số điểm đã dùng quay về.
            assert_eq!(points(&store).await, expected - 200, "round {round}");
            let due = minor(&store.seen(&order).await["amounts"], "due_minor");
            store.pays(&order, due).await;
            drain(&store).await;
            // Còn 2 cái: 200.000 − 20.000 = 180.000 đ: 18 điểm.
            expected += 18 - 200;
            assert_eq!(points(&store).await, expected, "round {round}");
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}
