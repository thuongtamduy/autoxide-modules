//! Phản ví dụ của lượt xem lại độc lập: mốc "đã xong quá 60 ngày" so với lúc chuyện trong tin xảy ra.

use super::carrier::{FakeCarrier, Mood};
use super::shop::{acme, packed, paid, rows, shop, twin};
use super::*;

async fn now_of(app: &TestApp) -> Timestamp {
    app.clock().run(async { Timestamp::now() }).await
}

fn cash_at(id: &str, when: Timestamp) -> Value {
    json!([{"id": id, "code": "X1", "status": null, "at": when, "collected": 125_000}])
}

async fn tell(app: &TestApp, hook: &str, tenant: &TenantContext, said: &Value) {
    let (status, answer) = send(app, hook, tenant.id(), said).await;
    assert_eq!(status.as_u16(), 200, "{answer}");
}

async fn hand_over(app: &TestApp, who: &str, parcel: &Value) {
    let uri = format!("/shipping/parcels/{}/status", id(parcel));
    ok(app, who, "POST", &uri, Some(json!({"status": "delivered"}))).await;
}

async fn cancel(app: &TestApp, who: &str, parcel: &Value) {
    let uri = format!("/shipping/parcels/{}/cancel", id(parcel));
    let body = json!({"note": "thôi", "cancelled_at_carrier": true});
    ok(app, who, "POST", &uri, Some(body)).await;
}

/// Kiện 1 giao xong; kiện 2 còn đi; cùng gõ X1. `closed` ngày sau hãng báo, tin ghi giờ lệch `shift` ngày so với lúc nhận. Trả (tiền đơn 1, đơn 2) lúc mới nhận và 57 ngày sau.
async fn sweep(test: &TestDatabase, closed: i64, shift: i64) -> [(i64, i64); 2] {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (one_order, one) = packed(&app, "boss", &a, Some("X1")).await;
    hand_over(&app, "boss", &one).await;
    let (two_order, _) = twin(&app, &acme, &b, "X1").await;
    app.clock().advance(Duration::from_days(closed));
    drain(&app).await;
    let now = now_of(&app).await;
    let when = match shift < 0 {
        true => now - Duration::from_days(-shift),
        false => now + Duration::from_days(shift),
    };
    tell(&app, &hook, &acme, &cash_at("1", when)).await;
    pass(&app, Duration::from_mins(20)).await;
    let first = (paid(&app, "boss", &one_order).await, paid(&app, "boss", &two_order).await);
    for _ in 0..19 {
        pass(&app, Duration::from_days(3)).await;
    }
    let last = (paid(&app, "boss", &one_order).await, paid(&app, "boss", &two_order).await);
    [first, last]
}

/// Mốc 60 ngày: trước mốc thì chờ, và chờ bao lâu cũng không tự vào đơn nào; sau mốc thì vào kiện còn đi ngay.
#[tokio::test]
async fn truoc_moc_cho_mai() {
    TestDatabase::run(async |test| assert_eq!(sweep(test, 58, 0).await, [(0, 0); 2]))
        .await
        .unwrap();
}

#[tokio::test]
async fn sau_moc_vao_ngay() {
    TestDatabase::run(async |test| assert_eq!(sweep(test, 62, 0).await, [(0, 125_000); 2]))
        .await
        .unwrap();
}

/// Giờ của hãng lệch về tương lai 30 ngày: vẫn tính từ lúc nhận.
#[tokio::test]
async fn gio_tuong_lai() {
    TestDatabase::run(async |test| assert_eq!(sweep(test, 40, 30).await, [(0, 0); 2]))
        .await
        .unwrap();
}

/// Giờ rất xa trong quá khứ: không tự vào đơn nào.
#[tokio::test]
async fn gio_qua_khu_xa() {
    TestDatabase::run(async |test| assert_eq!(sweep(test, 100, -3000).await, [(0, 0); 2]))
        .await
        .unwrap();
}

/// Kiện 1 (gõ X1) giao xong, đã thu tiền. `days` ngày sau hãng cấp lại X1; kiện 2 cũng mang nó rồi bị huỷ, mà hãng vẫn giao, thu tiền, rồi báo.
async fn cap_lai_roi_huy(test: &TestDatabase, days: i64) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (one_order, one) = packed(&app, "boss", &a, Some("X1")).await;
    hand_over(&app, "boss", &one).await;
    tell(&app, &hook, &acme, &cash_at("1", now_of(&app).await)).await;
    drain(&app).await;
    assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
    pass(&app, Duration::from_days(days)).await;
    let (_, two) = twin(&app, &acme, &b, "X1").await;
    // Dòng của tin 1 có thể đã dọn (60 ngày).
    let before = rows(&acme).await.len();
    cancel(&app, "boss", &two).await;
    app.clock().advance(Duration::from_days(1));
    tell(&app, &hook, &acme, &cash_at("2", now_of(&app).await)).await;
    pass(&app, Duration::from_mins(20)).await;
    let kept = rows(&acme).await;
    let uri = format!("/shipping/collections?parcel_id={}", id(&one));
    let cash = call(&app, "boss", "GET", &uri, None).await.1;
    let odd = cash["data"][0]["odd"] == json!(true);
    let loud = kept.len() > before && kept.last().unwrap().2.is_some();
    assert!(odd || loud, "tiền của đơn 2 mất im lặng ở kiện 1: {kept:?} {cash}");
}

#[tokio::test]
async fn cap_lai_roi_huy_70_ngay() {
    TestDatabase::run(async |test| cap_lai_roi_huy(test, 70).await).await.unwrap();
}

/// Cửa hàng thường, mã hãng trả hay gõ, tin tiền tới sau khi giao `days` ngày: vào đúng đơn, một lần, dù gửi hai lần.
#[tokio::test]
async fn cua_hang_thuong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.app.api::<FakeCarrier>().unwrap().set(Mood::Kind);
        for (code, days) in [(None, 1), (None, 70), (Some("G1"), 1), (Some("G2"), 70)] {
            let order = store.order(&store.fake, &pan).await;
            let mut body = json!({"order_id": order["id"]});
            if let Some(code) = code {
                body["tracking_code"] = json!(code);
            }
            let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
            hand_over(&store, "boss", &parcel).await;
            store.app.clock().advance(Duration::from_days(days));
            let mut said = cash_at(&format!("{code:?}{days}"), now_of(&store).await);
            said[0]["code"] = parcel["tracking_code"].clone();
            store.tells(said.clone()).await;
            pass(&store, Duration::from_mins(20)).await;
            store.tells(said).await;
            pass(&store, Duration::from_mins(20)).await;
            assert_eq!(paid(&store, "boss", &order).await, 125_000, "{code:?} {days}");
        }
        let kept = rows(&store.default_tenant()).await;
        assert!(kept.iter().all(|row| row.0 == "applied"), "{kept:?}");
    })
    .await
    .unwrap();
}
