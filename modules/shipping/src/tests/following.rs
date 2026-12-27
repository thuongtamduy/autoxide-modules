//! Đơn đi trước (nhân viên bấm ở màn hình đơn): kiện theo sau, không gọi ngược lại `orders`, và không bao giờ nói khác đơn.

use super::carrier::Mood;
use super::*;

async fn step(store: &Store, order: &Value, what: &str, body: Value) {
    let uri = format!("/orders/{}/{what}", id(order));
    ok(store, "boss", "POST", &uri, Some(body)).await;
    drain(store).await;
}

#[tokio::test]
async fn kien_theo_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.app.clock().advance(Duration::from_hours(1));
        step(&store, &order, "ship", json!({})).await;
        assert_eq!(store.seen(&parcel).await["status"], "picked_up");
        store.app.clock().advance(Duration::from_hours(5));
        step(&store, &order, "deliver", json!({"delivered_at": "2026-12-20T07:00:00Z"})).await;
        let seen = store.seen(&parcel).await;
        assert_eq!(
            (&seen["status"], &seen["delivered_at"]),
            (&json!("delivered"), &json!("2026-12-20T07:00:00Z"))
        );
        assert_eq!(store.journey(&parcel).await, ["waiting", "picked_up", "delivered"]);

        // Hàng về, ghi ở đơn.
        let (order, parcel) = store.packed(&store.own, &pan).await;
        step(&store, &order, "ship", json!({})).await;
        step(&store, &order, "undeliver", json!({"restock": true})).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], &seen["settled"]), (&json!("returned"), &json!(true)));
        assert_eq!(store.cash_of(&parcel).await["state"], "void");
        assert_eq!(store.stock_of(&pan).await, (8, 0));

        // Huỷ đơn trước khi hàng đi: kiện huỷ theo, vận đơn ở hãng cũng huỷ.
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        assert_eq!(store.carrier().live(), 1);
        step(&store, &order, "cancel", json!({"reason": "buyer_asked"})).await;
        assert_eq!(store.seen(&parcel).await["status"], "cancelled");
        assert_eq!(store.carrier().live(), 0);
        // Đơn đã huỷ thì không lập kiện được nữa.
        let body = json!({"order_id": order["id"]});
        refused(
            &store,
            "boss",
            "POST",
            "/shipping/parcels",
            Some(body),
            (409, "shipping.order_not_ready"),
        )
        .await;
        assert_eq!(audit(&store).await, 3);
    })
    .await
    .unwrap();
}

/// Đơn huỷ mà hãng không chịu huỷ vận đơn, hay im: kiện kêu lên cho tới khi có người xử lý.
#[tokio::test]
async fn don_huy_ma_hang_khong_chiu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Refuses);
        step(&store, &order, "cancel", json!({"reason": "buyer_asked"})).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], &seen["problem"]), (&json!("waiting"), &json!("shipping.order_cancelled")));
        // Hãng tới lấy hàng thật: kiện vẫn đi được, vẫn kêu; không giao được cho đơn đã huỷ; hàng về thì hết việc.
        store.app.clock().set(at("2026-12-21T08:00:00Z"));
        let code = &parcel["tracking_code"];
        store.tells(json!([{"id": "1", "code": code, "status": "picked_up", "at": "2026-12-21T01:00:00Z"}])).await;
        let seen = store.seen(&parcel).await;
        assert_eq!(seen["problem"], "shipping.order_cancelled", "{seen}");
        store.app.clock().advance(Duration::from_hours(1));
        store.cannot_say(&parcel, json!({"status": "delivered"}), (409, "shipping.order_cancelled")).await;
        store.say(&parcel, json!({"status": "returning"})).await;
        store.app.clock().advance(Duration::from_hours(1));
        let done = store.say(&parcel, json!({"status": "returned", "restock": true})).await;
        assert_eq!((&done["settled"], &done["problem"]), (&json!(true), &Value::Null));
        // Kho chưa bao giờ bị trừ cho đơn này, nên cũng không được cộng thêm.
        assert_eq!(store.stock_of(&pan).await, (9, 0));
        drain(&store).await;
    })
    .await
    .unwrap();
}

/// Số còn nợ đổi sau khi lập kiện: chưa đặt hãng thì số phải thu đổi theo; hãng đang thu hộ số cũ thì báo người.
#[tokio::test]
async fn so_phai_thu_doi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        let pay = |sum: i64| json!({"key": format!("{sum}"), "method": "bank_transfer", "amount_minor": sum, "reference": format!("GD{sum}")});
        step(&store, &order, "payments", pay(30_000)).await;
        assert_eq!(minor(&store.seen(&parcel).await, "cash_minor"), 100_000);
        assert_eq!(minor(&store.cash_of(&parcel).await, "expected_minor"), 100_000);
        step(&store, &order, "payments", pay(100_000)).await;
        assert_eq!(store.cash_of(&parcel).await["state"], "void");
        store.say(&parcel, json!({"status": "delivered"})).await;

        let (order, parcel) = store.packed(&store.fake, &pan).await;
        step(&store, &order, "payments", pay(25_000)).await;
        let seen = store.seen(&parcel).await;
        let told = (minor(&seen, "cash_minor"), minor(&seen, "carrier_cash_minor"));
        assert_eq!((&seen["problem"], told), (&json!("shipping.cash_changed"), (100_000, 125_000)));
        // Hãng sửa số thu hộ theo lời cửa hàng: ghi lại ở đây thì hết vướng.
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let fixed = json!({"carrier_cash_minor": 100_000});
        let fixed = ok(&store, "boss", "PATCH", &uri, Some(fixed)).await;
        assert_eq!((&fixed["problem"], minor(&fixed, "carrier_cash_minor")), (&Value::Null, 100_000));
        // Huỷ kiện, lập lại: hãng thu đúng số mới, hết vướng.
        ok(&store, "boss", "POST", &format!("/shipping/parcels/{}/cancel", id(&parcel)), Some(json!({}))).await;
        let again = store.pack(&order).await;
        assert_eq!((&again["problem"], minor(&again, "cash_minor")), (&Value::Null, 100_000));
        // Kiện tự giao: không hãng nào được nhờ thu.
        let (_, own) = store.packed(&store.own, &pan).await;
        let uri = format!("/shipping/parcels/{}", id(&own));
        let (status, answer) = call(&store, "boss", "PATCH", &uri, Some(json!({"carrier_cash_minor": 1}))).await;
        assert_eq!((status.as_u16(), problems(&answer)), (422, vec!["carrier_cash_minor:not_booked".to_owned()]));
        assert_eq!(audit(&store).await, 4);
    })
    .await
    .unwrap();
}

/// Hãng báo đã giao mà đơn không theo được (người mua chưa trả tiền): kiện vẫn ghi sự thật, kêu lên; sửa xong bấm thử lại thì khớp.
#[tokio::test]
async fn hang_giao_ma_don_chua_theo_kip() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.unpaid_again(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-21T08:00:00Z"));
        let code = &parcel["tracking_code"];
        store.tells(json!([{"id": "1", "code": code, "status": "delivered", "at": "2026-12-21T01:00:00Z"}])).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], &seen["problem"]), (&json!("delivered"), &json!("orders.not_paid")));
        let retry = format!("/shipping/parcels/{}/retry", id(&parcel));
        refused(&store, "boss", "POST", &retry, None, (409, "orders.not_paid")).await;
        let pay = json!({"key": "1", "method": "bank_transfer", "amount_minor": 125_000, "reference": "GD"});
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(pay)).await;
        let done = ok(&store, "boss", "POST", &retry, None).await;
        assert_eq!(done["problem"], Value::Null);
        let sold = store.order_seen(&order).await;
        assert_eq!((&sold["status"], &sold["delivered_at"]), (&json!("delivered"), &json!("2026-12-21T01:00:00Z")));
        ok(&store, "boss", "POST", &retry, None).await;
        assert_eq!(store.stock_of(&pan).await, (8, 0));
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Đơn được ghi đã giao trước, hãng báo sau với giờ khác: thuế chốt theo đơn, kiện nói theo đơn, không vướng.
#[tokio::test]
async fn don_da_giao_hang_bao_sau() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-21T08:00:00Z"));
        let uri = format!("/orders/{}", id(&order));
        ok(&store, "boss", "POST", &format!("{uri}/ship"), Some(json!({}))).await;
        ok(&store, "boss", "POST", &format!("{uri}/deliver"), Some(json!({}))).await;
        // Event của đơn chưa kịp tới thì hãng đã báo.
        store.app.clock().advance(Duration::from_mins(5));
        let code = &parcel["tracking_code"];
        store.tells(json!([{"id": "1", "code": code, "status": "delivered", "at": "2026-12-21T07:00:00Z", "collected": 125_000}])).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["delivered_at"], &seen["problem"]), (&json!("2026-12-21T08:00:00Z"), &Value::Null));
        assert_eq!(minor(&store.order_seen(&order).await["amounts"], "paid_minor"), 125_000);
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Event của đơn mất hẳn (module tắt lúc đó): lượt đối soát đầu ngày đưa kiện về đúng chỗ.
#[tokio::test]
async fn doi_soat_dau_ngay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        let uri = format!("/orders/{}/ship", id(&order));
        ok(&store, "boss", "POST", &uri, Some(json!({}))).await;
        drain(&store).await;
        // Kéo kiện về như thể event không bao giờ tới.
        let tenant = store.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let update = write.update::<crate::entity::Parcel>();
        let update = update.set(crate::entity::Parcel::STATUS, "waiting".to_owned());
        update.set(crate::entity::Parcel::PICKED_UP_AT, None).exec().await.unwrap();
        write.commit().await.unwrap();
        pass(&store, Duration::from_days(1)).await;
        assert_eq!(store.seen(&parcel).await["status"], "picked_up");
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}
