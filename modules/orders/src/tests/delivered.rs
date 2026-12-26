//! Ngày giao thật: ghi muộn vẫn chốt thuế theo ngày người mua nhận hàng, trong giới hạn, và không ăn mất hạn trả hàng của họ.

use autoxide_testkit::tool;

use super::*;
use crate::api::Orders;

/// Chảo 108.000 + phí giao 30.000: thuế ở mức 8% và 10%.
const TAX_8: i64 = 10_222;
const TAX_10: i64 = 12_545;

fn deliver_uri(order: &Value) -> String {
    format!("/orders/{}/deliver", id(order))
}

/// Đơn đã rời cửa hàng lúc 10:00 ngày 30/12/2026 ở Việt Nam.
async fn shipped(store: &Store, pan: &str) -> Value {
    store.clock().set(at("2026-12-30T03:00:00Z"));
    let (order, _) = store.guest_buys(&[(pan, 1)], json!({})).await;
    store.steps(&order, &["confirm", "ship"]).await;
    order
}

fn tax(order: &Value) -> (i64, i64, String, String, bool) {
    let amounts = &order["amounts"];
    (
        minor(amounts, "total_minor"),
        minor(amounts, "tax_minor"),
        text(&amounts["tax_rates"][0]["rate"]),
        text(&amounts["taxed_on"]),
        amounts["tax_final"].as_bool().unwrap(),
    )
}

/// Hàng giao 31/12, bấm ngày 02/01: chốt 8%. Mốc là nửa đêm ở Việt Nam, không phải theo UTC.
#[tokio::test]
async fn bam_muon_qua_ngay_doi_muc_thue() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let cases = [
            ("2026-12-31T08:30:00Z", TAX_8, "8%", "2026-12-31"),
            // 23:59:59 ngày 31/12, rồi đúng 00:00 ngày 01/01.
            ("2026-12-31T16:59:59Z", TAX_8, "8%", "2026-12-31"),
            ("2026-12-31T17:00:00Z", TAX_10, "10%", "2027-01-01"),
        ];
        for (received, expected, rate, day) in cases {
            let order = shipped(&store, &pan).await;
            store.clock().set(at("2027-01-02T02:00:00Z"));
            let body = json!({"delivered_at": received});
            // Lần hai như bấm lại: không thêm gì.
            for _ in 0..2 {
                ok(&store, "boss", "POST", &deliver_uri(&order), Some(body.clone())).await;
            }
            let seen = store.seen(&order).await;
            assert_eq!(
                tax(&seen),
                (138_000, expected, rate.into(), day.into(), true),
                "{received}"
            );
            assert_eq!(at(&text(&seen["delivered_at"])), at(received));
            assert_eq!(at(&text(&seen["delivery_recorded_at"])), at("2027-01-02T02:00:00Z"));
        }
        // Không nêu ngày thì là hôm nay.
        let order = shipped(&store, &pan).await;
        store.clock().set(at("2027-01-02T02:00:00Z"));
        store.step(&order, "deliver").await;
        assert_eq!(tax(&store.seen(&order).await).1, TAX_10);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Lịch sử giữ ai ghi và ghi lúc nào; người mua thì thấy lúc họ nhận hàng.
#[tokio::test]
async fn lich_su_giu_nguoi_ghi_va_luc_ghi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.clock().set(at("2026-12-30T03:00:00Z"));
        let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
        store.steps(&order, &["confirm", "ship"]).await;
        store.clock().set(at("2027-01-02T02:00:00Z"));
        let body = json!({"delivered_at": "2026-12-31T08:30:00Z"});
        ok(&store, "boss", "POST", &deliver_uri(&order), Some(body)).await;
        let uri = format!("/orders/{}/history?order=asc", id(&order));
        let (_, page) = call(&store, "boss", "GET", &uri, None).await;
        let rows = page["data"].as_array().unwrap();
        let row = rows.iter().find(|row| row["action"] == "delivered").unwrap();
        assert_eq!(at(&text(&row["created_at"])), at("2027-01-02T02:00:00Z"));
        assert_eq!(text(&row["created_by"]), Uuid::from_u128(BOSS).to_string());
        let mine = ok(&store, "lan", "GET", &format!("/orders/me/{}", id(&order)), None).await;
        let steps = mine["steps"].as_array().unwrap();
        let step = steps.iter().find(|step| step["action"] == "delivered").unwrap();
        assert_eq!(at(&text(&step["at"])), at("2026-12-31T08:30:00Z"));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Không ở tương lai, không trước lúc hàng rời cửa hàng, không đổi được khi thuế đã chốt.
#[tokio::test]
async fn ngay_giao_khong_the_co() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = shipped(&store, &pan).await;
        let uri = deliver_uri(&order);
        store.clock().set(at("2027-01-02T02:00:00Z"));
        for (received, code) in [
            ("2027-01-02T02:00:01Z", "future"),
            ("2026-12-30T02:59:59Z", "before_shipping"),
            // Lùi tới trước cả lúc đặt hàng, kể cả với người có quyền lùi ngày.
            ("2026-12-01T00:00:00Z", "before_shipping"),
        ] {
            let body = Some(json!({"delivered_at": received}));
            let (status, answer) = call(&store, "boss", "POST", &uri, body).await;
            assert_eq!(
                (status.as_u16(), problems(&answer)),
                (422, vec![format!("delivered_at:{code}")]),
                "{received}"
            );
        }
        let seen = store.seen(&order).await;
        assert_eq!((&seen["status"], &seen["delivered_at"]), (&json!("shipped"), &Value::Null));
        // Đúng lúc rời cửa hàng thì được.
        let first = Some(json!({"delivered_at": "2026-12-30T03:00:00Z"}));
        ok(&store, "boss", "POST", &uri, first).await;
        let other = Some(json!({"delivered_at": "2027-01-01T03:00:00Z"}));
        refused(&store, "boss", "POST", &uri, other, (409, "orders.already_delivered")).await;
        // Bấm lại mà không nêu ngày: không phải là đổi ngày.
        store.step(&order, "deliver").await;
        assert_eq!(tax(&store.seen(&order).await).3, "2026-12-30");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Lùi quá bảy ngày cần quyền riêng, bằng REST lẫn MCP; trong bảy ngày thì người giao hàng tự ghi được.
#[tokio::test]
async fn lui_xa_can_quyen_rieng() {
    TestDatabase::run(async |test| {
        let app = people(builder(test))
            .user("driver", 0xd1, &["orders.read", "orders.fulfil"])
            .user("lead", 0xd2, &["orders.read", "orders.fulfil", "orders.deliveries.backdate"])
            .user("only-late", 0xd3, &["orders.read", "orders.deliveries.backdate"]);
        let store = stock_up(app.build().await.unwrap()).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (near, far) = (shipped(&store, &pan).await, shipped(&store, &pan).await);
        let received = json!({"delivered_at": "2026-12-31T03:00:00Z"});
        // Tròn bảy ngày sau.
        store.clock().set(at("2027-01-07T03:00:00Z"));
        ok(&store, "driver", "POST", &deliver_uri(&near), Some(received.clone())).await;
        assert_eq!(tax(&store.seen(&near).await).1, TAX_8);
        store.clock().set(at("2027-01-07T03:00:01Z"));
        let uri = deliver_uri(&far);
        for who in ["driver", "only-late"] {
            let (status, answer) = call(&store, who, "POST", &uri, Some(received.clone())).await;
            assert_eq!(status.as_u16(), 403, "{who}: {answer}");
            let client = store.mcp(who).await.unwrap();
            let args = json!({"id": id(&far), "delivered_at": received["delivered_at"]});
            let answer = client.call_tool(tool("orders.deliver_order", args)).await;
            assert!(answer.is_err() || answer.unwrap().is_error == Some(true), "{who}");
            client.cancel().await.unwrap();
        }
        assert_eq!(store.seen(&far).await["status"], "shipped");
        let client = store.mcp("lead").await.unwrap();
        let args = json!({"id": id(&far), "delivered_at": received["delivered_at"]});
        let answer = client.call_tool(tool("orders.deliver_order", args)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        client.cancel().await.unwrap();
        assert_eq!(tax(&store.seen(&far).await).1, TAX_8);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Trước lúc ghi thì người mua chưa xin trả được, nên hạn trả tính từ lúc ghi: ghi muộn không làm họ mất hạn, và đơn không tự đóng sớm.
#[tokio::test]
async fn ghi_muon_khong_an_han_tra_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let uri = format!("/orders/settings/{}", root(&store).as_uuid());
        ok(&store, "boss", "PUT", &uri, Some(json!({"return_days": 7}))).await;
        store.clock().set(at("2026-12-30T03:00:00Z"));
        let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
        store.steps(&order, &["confirm", "ship"]).await;
        // Giao ngay hôm đó, 40 ngày sau mới ghi: quá cả 7 ngày đổi ý lẫn 30 ngày hàng lỗi nếu tính từ lúc nhận.
        store.clock().set(at("2027-02-08T03:00:00Z"));
        let body = json!({"delivered_at": "2026-12-30T04:00:00Z"});
        ok(&store, "boss", "POST", &deliver_uri(&order), Some(body)).await;
        store.pays(&order, 138_000).await;
        pass(&store, Duration::from_days(1)).await;
        let mine = ok(&store, "lan", "GET", &format!("/orders/me/{}", id(&order)), None).await;
        assert_eq!(mine["status"], "delivered");
        let windows = mine["return_windows"].as_array().unwrap();
        let until = |reason: &str| {
            let window = windows.iter().find(|window| window["reason"] == reason).unwrap();
            at(&text(&window["until"]))
        };
        assert_eq!(until("changed_mind"), at("2027-02-15T03:00:00Z"));
        assert_eq!(until("defective"), at("2027-03-10T03:00:00Z"));
        let part = mine["lines"][0]["parts"][0]["id"].clone();
        let ask = json!({"key": "1", "reason": "changed_mind", "lines": [{"part_id": part, "quantity": 1}]});
        ok(&store, "lan", "POST", &format!("/orders/me/{}/returns", id(&order)), Some(ask)).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Module vận chuyển báo ngày hãng nêu: cùng giới hạn, báo lại không thêm gì, không cần quyền lùi ngày.
#[tokio::test]
async fn module_khac_bao_da_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = shipped(&store, &pan).await;
        let (tenant, orders) = (store.default_tenant(), store.api::<dyn Orders>().unwrap());
        let key = uuid(&id(&order));
        store.clock().set(at("2027-01-20T02:00:00Z"));
        let tell = async |moment: &str| {
            orders.delivered(&tenant, Actor::system(), key, Some(at(moment))).await
        };
        for wrong in ["2027-01-21T00:00:00Z", "2026-12-29T00:00:00Z"] {
            assert!(tell(wrong).await.is_err(), "{wrong}");
        }
        for _ in 0..2 {
            tell("2026-12-31T08:30:00Z").await.unwrap();
        }
        orders.delivered(&tenant, Actor::system(), key, None).await.unwrap();
        let error = tell("2027-01-01T08:30:00Z").await.unwrap_err();
        assert_eq!(error.code(), "orders.already_delivered");
        let info = orders.orders(&tenant, &[key]).await.unwrap().remove(0);
        assert_eq!(info.delivered_at, Some(at("2026-12-31T08:30:00Z")));
        assert_eq!((info.tax_final, info.tax_minor), (true, TAX_8));
        audit(&store).await;
    })
    .await
    .unwrap();
}
