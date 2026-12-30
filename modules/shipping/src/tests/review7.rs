//! Phản ví dụ của lượt kiểm độc lập thứ ba: mã vận đơn gõ tay, một mẻ có tin hỏng, đặt lại sau khi mất câu trả lời.

use super::carrier::Mood;
use super::*;

fn news(id: &str, code: &Value, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

/// Người gõ nhầm mã X vào kiện 1, rồi hãng trả đúng X cho kiện 2, giao và thu tiền.
#[tokio::test]
async fn ma_go_tay_thang_ma_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let wrong = store.order(&store.fake, &pan).await;
        let body = json!({"order_id": wrong["id"], "tracking_code": "X1"});
        let one = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        store.carrier().0.lock().unwrap().next_code = Some("X1".to_owned());
        let (right, two) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store
            .tells(news("1", &json!("X1"), "delivered", "2026-12-20T08:00:00Z", Some(125_000)))
            .await;
        drain(&store).await;
        let paid = |order: Value| minor(&order["amounts"], "paid_minor");
        assert_eq!(
            (paid(store.order_seen(&wrong).await), paid(store.order_seen(&right).await)),
            (0, 125_000),
            "một: {} hai: {}",
            store.seen(&one).await,
            store.seen(&two).await
        );
    })
    .await
    .unwrap();
}

/// Một mẻ: tin hỏng (mã có ký tự NUL) đứng trước tin tốt.
#[tokio::test]
async fn me_co_ky_tu_nul() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let mut all = news("1", &json!("A\u{0}B"), "picked_up", "2026-12-20T08:00:00Z", None);
        let good = news("2", &parcel["tracking_code"], "picked_up", "2026-12-20T08:00:00Z", None);
        all.as_array_mut().unwrap().push(good[0].clone());
        let hook = store.hook().await;
        let (status, answer) = send(&store, &hook, store.default_tenant().id(), &all).await;
        assert_eq!(
            (status.as_u16(), &store.seen(&parcel).await["status"]),
            (200, &json!("picked_up")),
            "{answer}"
        );
    })
    .await
    .unwrap();
}

/// Gõ nhầm mã X (của đơn 2) vào đơn 1, huỷ kiện 1, rồi lập kiện cho đơn 2 với đúng mã X.
#[tokio::test]
async fn ma_ket_o_kien_da_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (first, second) =
            (store.order(&store.fake, &pan).await, store.order(&store.fake, &pan).await);
        let body = json!({"order_id": first["id"], "tracking_code": "X1"});
        let one = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        let uri = format!("/shipping/parcels/{}", id(&one));
        let gone = json!({"cancelled_at_carrier": true, "note": "gõ nhầm đơn"});
        ok(&store, "boss", "POST", &format!("{uri}/cancel"), Some(gone)).await;
        let fixed = call(&store, "boss", "PATCH", &uri, Some(json!({"tracking_code": ""}))).await;
        let body = json!({"order_id": second["id"], "tracking_code": "X1"});
        let two = call(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store
            .tells(news("1", &json!("X1"), "delivered", "2026-12-20T08:00:00Z", Some(125_000)))
            .await;
        drain(&store).await;
        let paid = |order: Value| minor(&order["amounts"], "paid_minor");
        assert_eq!(
            (
                two.0.as_u16(),
                paid(store.order_seen(&first).await),
                paid(store.order_seen(&second).await)
            ),
            (201, 0, 125_000),
            "gỡ mã: {fixed:?}; lập kiện 2: {}",
            two.1
        );
    })
    .await
    .unwrap();
}

/// Hãng nhận đặt, câu trả lời mất; lần hỏi lại bị module từ chối (nơi gửi bị bỏ); đặt lại nơi gửi rồi bấm đặt: không thành hai vận đơn.
#[tokio::test]
async fn dat_lai_khong_thanh_hai_van_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.carrier().set(Mood::LostAnswer);
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Kind);
        let sender = format!("/shipping/senders/{}", root(&store).as_uuid());
        ok(&store, "boss", "PUT", &sender, Some(json!({"sender": null}))).await;
        pass(&store, Duration::from_mins(20)).await;
        let before = store.seen(&parcel).await;
        assert_eq!(
            (&before["booking"], &before["problem"]),
            (&json!("refused"), &json!("shipping.sender_missing"))
        );
        let body = json!({"sender": {"name": "N", "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "1"}});
        ok(&store, "boss", "PUT", &sender, Some(body)).await;
        let uri = format!("/shipping/parcels/{}/book", id(&parcel));
        ok(&store, "boss", "POST", &uri, None).await;
        pass(&store, Duration::from_mins(20)).await;
        assert_eq!(store.seen(&parcel).await["booking"], "booked");
        assert_eq!(store.carrier().live(), 1);
    })
    .await
    .unwrap();
}
