//! Hàng không được nhận tiền mặt (rượu, bia bán trên mạng), và đơn người mua tự tới lấy.

use super::*;

/// Từ nay mọi hàng của cửa hàng không nhận tiền mặt.
async fn forbid_cash(store: &Store) {
    let rule = json!({"kind": "no_cash", "reason": "Rượu, bia", "effective_from": "2020-01-01"});
    ok(store, "boss", "POST", "/catalog/rules", Some(rule)).await;
    drain(store).await;
}

/// Đơn chuyển khoản đã trả đủ: không ai ghi được tiền mặt cho nó, ở kiện, ở khoản thu hay bằng cách nào khác; hãng nói đã thu thì có người phải xem.
#[tokio::test]
async fn khong_thu_tien_mat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let beer = store.goods("BIA", 100_000, 9).await;
        forbid_cash(&store).await;
        let body = |method: &str| json!({"key": method, "org_id": root(&store).as_uuid(), "name": "Ada Example", "phone": "0912345678",
            "lines": [{"variant_id": beer, "quantity": 1}], "address": {"province_code": "01", "commune_code": "00004", "line": "1"},
            "shipping_method": chosen(&store.fake), "payment_method": method});
        let (status, answer) = call(&store, "boss", "POST", "/orders", Some(body("cod"))).await;
        assert_eq!((status.as_u16(), problems(&answer)), (422, vec!["payment_method:not_offered".to_owned()]));
        let order = ok(&store, "boss", "POST", "/orders", Some(body("bank_transfer"))).await;
        let uri = format!("/orders/{}", id(&order));
        ok(&store, "boss", "POST", &format!("{uri}/confirm"), None).await;
        let pay = json!({"key": "1", "method": "bank_transfer", "amount_minor": 125_000, "reference": "GD1"});
        ok(&store, "boss", "POST", &format!("{uri}/payments"), Some(pay)).await;
        let parcel = store.pack(&order).await;
        assert_eq!((&parcel["cash_minor"], &parcel["carrier_cash_minor"]), (&json!(0), &json!(0)));
        let expected = (409, "shipping.cash_not_allowed");
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        store.cannot_say(&parcel, json!({"status": "delivered", "collected_minor": 10_000}), expected).await;
        // Hãng báo đã thu: chuyện đã xảy ra thì ghi, đơn không nhận, người đối soát được gọi.
        store.tells(json!([{"id": "1", "code": parcel["tracking_code"], "status": "delivered", "at": "2026-12-20T09:00:00Z", "collected": 10_000}])).await;
        drain(&store).await;
        let cash = store.cash_of(&parcel).await;
        assert_eq!(
            (&cash["state"], &cash["odd"], &cash["problem"]),
            (&json!("refused"), &json!(true), &json!("orders.cash_not_allowed"))
        );
        let record = format!("/shipping/collections/{}/record", id(&cash));
        refused(&store, "boss", "POST", &record, Some(json!({"collected_minor": 10_000})), expected).await;
        let seen = store.order_seen(&order).await;
        assert_eq!((&seen["status"], minor(&seen["amounts"], "paid_minor")), (&json!("delivered"), 125_000));
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Đơn tự tới lấy: không tên bên giao, không mã, không đổi sang gửi đi được; bán tại cửa hàng thì nhận tiền mặt.
#[tokio::test]
async fn tu_toi_lay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let beer = store.goods("BIA", 100_000, 9).await;
        forbid_cash(&store).await;
        let order = store.order(&store.pickup, &beer).await;
        let new = |more: Value| {
            let mut body = json!({"order_id": order["id"]});
            for (key, value) in more.as_object().unwrap() {
                body[key] = value.clone();
            }
            Some(body)
        };
        for (body, wrong) in [
            (json!({"carrier_name": "Xe Nhanh"}), "carrier_name:pickup"),
            (json!({"tracking_code": "XN1"}), "tracking_code:pickup"),
            (json!({"service_id": store.own}), "service_id:no_address"),
        ] {
            let (status, answer) =
                call(&store, "boss", "POST", "/shipping/parcels", new(body)).await;
            assert_eq!((status.as_u16(), problems(&answer)), (422, vec![wrong.to_owned()]));
        }
        let parcel = store.pack(&order).await;
        assert_eq!((&parcel["kind"], minor(&parcel, "cash_minor")), (&json!("pickup"), 100_000));
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let (status, answer) =
            call(&store, "boss", "PATCH", &uri, Some(json!({"carrier_name": "Xe Nhanh"}))).await;
        assert_eq!(
            (status.as_u16(), problems(&answer)),
            (422, vec!["carrier_name:pickup".to_owned()])
        );
        store.say(&parcel, json!({"status": "ready"})).await;
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "delivered", "collected_minor": 100_000})).await;
        let seen = store.order_seen(&order).await;
        assert_eq!(
            (&seen["status"], minor(&seen["amounts"], "paid_minor")),
            (&json!("delivered"), 100_000)
        );
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}
