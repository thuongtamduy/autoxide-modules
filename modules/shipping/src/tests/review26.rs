//! Hãng cấp lại một mã cho kiện khác, và tiền của mã không ai có.

use super::shop::{acme, next_code, packed, paid, rows, shop};
use super::*;

pub(super) async fn now(app: &TestApp) -> Timestamp {
    app.clock().run(async { Timestamp::now() }).await
}

pub(super) fn cash_at(id: &str, code: &str, sum: i64, at: Timestamp) -> Value {
    json!([{"id": id, "code": code, "status": null, "at": at, "collected": sum}])
}

pub(super) async fn set_status(app: &TestApp, who: &str, parcel: &Value, status: &str) {
    let uri = format!("/shipping/parcels/{}/status", id(parcel));
    ok(app, who, "POST", &uri, Some(json!({"status": status}))).await;
    drain(app).await;
}

/// Kiện cũ (mã người gõ) chưa ghi là xong vì tin "đã giao" của nó đã mất, hay hàng đang quay về; rồi hãng trả chính mã đó cho kiện mới: kiện cũ không giành được tiền của kiện mới đã giao.
#[tokio::test]
async fn kien_cu_chua_dong_khong_gianh_tien() {
    for last in ["in_transit", "returning"] {
        TestDatabase::run(async |test| {
            let (app, acme, tree) = acme(test).await;
            let a = shop(&app, tree.a.as_uuid(), "A").await;
            let b = shop(&app, tree.b.as_uuid(), "B").await;
            let hook = hook_of(&app, "boss").await;
            let (old_order, old) = packed(&app, "boss", &a, Some("X1")).await;
            app.clock().advance(Duration::from_hours(1));
            set_status(&app, "boss", &old, last).await;
            app.clock().advance(Duration::from_days(10));
            next_code(&app, "X1");
            let (new_order, new) = packed(&app, "boss", &b, None).await;
            app.clock().advance(Duration::from_days(1));
            set_status(&app, "boss", &new, "delivered").await;
            let said = cash_at("9", "X1", 125_000, now(&app).await);
            assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
            pass(&app, Duration::from_mins(20)).await;
            let got = (paid(&app, "boss", &old_order).await, paid(&app, "boss", &new_order).await);
            assert_eq!(got, (0, 125_000), "{:?}", rows(&acme).await);
        })
        .await
        .unwrap();
    }
}

/// Người gõ X11 thay vì X1, hãng báo tiền của X1: không ai có mã đó. Quá một ngày thì cửa hàng được báo và số liệu đếm nó; tin chỉ kể hành trình thì không. Sửa mã trước khi tin bị bỏ thì tiền vào đơn.
#[tokio::test]
async fn tien_cua_ma_go_nham_thi_bao() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (order, parcel) = packed(&app, "boss", &b, Some("X11")).await;
        let when = now(&app).await;
        let walk = json!([{"id": "0", "code": "X7", "status": "in_transit", "at": when, "collected": null}]);
        for said in [walk, cash_at("1", "X1", 125_000, when)] {
            assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        }
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(waiting_for_a_person(&app).await, (0, 0));
        pass(&app, Duration::from_hours(25)).await;
        assert_eq!(waiting_for_a_person(&app).await, (1, 1));
        super::shop::fix(&app, "boss", &parcel, "X1").await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "boss", &order).await, 125_000);
        assert_eq!(waiting_for_a_person(&app).await, (0, 1));
    })
    .await
    .unwrap();
}

/// (số liệu tổng quan, số lần đã báo) của tin chờ người.
async fn waiting_for_a_person(app: &TestApp) -> (i64, usize) {
    let sent = app.api::<FakeNotifier>().unwrap().sent();
    let told = sent.iter().filter(|one| one.kind == "shipping.update_waiting").count();
    let (_, body) = call(app, "boss", "GET", "/kernel/figures?limit=100", None).await;
    let all = body["data"].as_array().unwrap();
    let one = all.iter().find(|one| one["id"] == "shipping.updates_undecided").unwrap();
    (one["count"].as_i64().unwrap(), told)
}
