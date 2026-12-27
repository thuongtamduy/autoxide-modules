//! Hãng vận chuyển: đặt vận đơn, huỷ, nhãn, và tin gửi về (lặp, sai thứ tự, giả, tới trước câu trả lời đặt).

use super::carrier::{Mood, sign};
use super::*;

fn event(id: &str, code: &Value, status: &str, at: &str) -> Value {
    json!({"id": id, "code": code, "status": status, "at": at})
}

#[tokio::test]
async fn dat_van_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        assert_eq!(
            (&parcel["booking"], &parcel["tracking_code"]),
            (&json!("booked"), &json!("FK000001"))
        );
        assert_eq!(
            (&parcel["carrier"], &parcel["carrier_name"]),
            (&json!("fake"), &json!("Hãng Giả"))
        );
        {
            let carrier = store.carrier();
            let book = carrier.0.lock().unwrap();
            assert_eq!(book.last_to, "Ada Example|Cửa hàng Ví Dụ");
            assert_eq!(
                book.bookings.values().next().unwrap().2,
                125_000,
                "hãng thu hộ đúng số còn nợ"
            );
        }
        // Đã đặt thì chỉ sửa được ghi chú; nhãn lấy thẳng từ hãng, không ai giữ lại.
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        ok(&store, "boss", "PATCH", &uri, Some(json!({"note": "x"}))).await;
        refused(
            &store,
            "boss",
            "PATCH",
            &uri,
            Some(json!({"weight_grams": 5})),
            (409, "shipping.parcel_booked"),
        )
        .await;
        let label = store.get(&format!("/api/v1{uri}/label")).token("boss").send().await.unwrap();
        assert_eq!(
            (label.status_code().as_u16(), label.header("content-type")),
            (200, "application/pdf")
        );
        assert!(
            label.header("cache-control").contains("no-store"),
            "{}",
            label.header("cache-control")
        );
        assert!(label.text().contains("FK000001"));
        store.carrier().set(Mood::Down);
        refused(
            &store,
            "boss",
            "GET",
            &format!("{uri}/label"),
            None,
            (503, "shipping.carrier_unavailable"),
        )
        .await;
        store.carrier().set(Mood::Kind);
        let (_, own) = store.packed(&store.own, &pan).await;
        let own = format!("/shipping/parcels/{}/label", id(&own));
        refused(&store, "boss", "GET", &own, None, (409, "shipping.no_label")).await;
        // Huỷ kiện thì huỷ cả ở hãng.
        let gone = ok(&store, "boss", "POST", &format!("{uri}/cancel"), Some(json!({}))).await;
        assert_eq!((&gone["status"], &gone["booking"]), (&json!("cancelled"), &json!("cancelled")));
        assert_eq!(store.carrier().live(), 0);
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Hãng từ chối: kiện nói lý do, người ta sửa rồi đặt lại. Hãng im: job hỏi lại, và không bao giờ đặt hai vận đơn.
#[tokio::test]
async fn hang_tu_choi_hay_im() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.carrier().set(Mood::Refuses);
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        assert_eq!(
            (&parcel["booking"], &parcel["problem"]),
            (&json!("refused"), &json!("fake.refused"))
        );
        let again = format!("/shipping/parcels/{}/book", id(&parcel));
        refused(&store, "boss", "POST", &again, None, (409, "fake.refused")).await;
        store.carrier().set(Mood::Kind);
        let booked = ok(&store, "boss", "POST", &again, None).await;
        assert_eq!((&booked["booking"], &booked["problem"]), (&json!("booked"), &Value::Null));
        ok(&store, "boss", "POST", &again, None).await;

        store.carrier().set(Mood::LostAnswer);
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        assert_eq!(
            (&parcel["booking"], &parcel["tracking_code"]),
            (&json!("to_book"), &Value::Null)
        );
        drain(&store).await;
        store.carrier().set(Mood::Kind);
        pass(&store, Duration::from_mins(20)).await;
        let seen = store.seen(&parcel).await;
        assert_eq!(
            (&seen["booking"], &seen["tracking_code"]),
            (&json!("booked"), &json!("FK000002"))
        );
        assert_eq!(store.carrier().live(), 2);

        // Huỷ mà hãng im: kiện chờ, job huỷ nốt.
        store.carrier().set(Mood::Down);
        let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
        let waits = ok(&store, "boss", "POST", &uri, Some(json!({}))).await;
        assert_eq!((&waits["status"], &waits["booking"]), (&json!("waiting"), &json!("to_cancel")));
        store.carrier().set(Mood::Kind);
        pass(&store, Duration::from_mins(20)).await;
        assert_eq!(store.seen(&parcel).await["status"], "cancelled");
        assert_eq!(store.carrier().live(), 1);

        // Hãng không chịu huỷ: vận đơn còn đó, kiện còn đó, và người bấm được biết.
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Refuses);
        let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
        refused(&store, "boss", "POST", &uri, Some(json!({})), (409, "fake.refused")).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], &seen["booking"]), (&json!("waiting"), &json!("booked")));
        // Tự huỷ ở trang của hãng rồi: không gọi hãng nữa.
        let gone =
            ok(&store, "boss", "POST", &uri, Some(json!({"cancelled_at_carrier": true}))).await;
        assert_eq!(gone["status"], "cancelled");
    })
    .await
    .unwrap();
}

/// Chưa khai nơi gửi, đơn ở nơi chưa có tài khoản: nói ra điều thiếu.
#[tokio::test]
async fn thieu_noi_gui() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let uri = format!("/shipping/senders/{}", root(&store).as_uuid());
        ok(&store, "boss", "PUT", &uri, Some(json!({"sender": null}))).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        assert_eq!(
            (&parcel["booking"], &parcel["problem"]),
            (&json!("refused"), &json!("shipping.sender_missing"))
        );
        assert_eq!(store.carrier().calls("book"), 0);
    })
    .await
    .unwrap();
}

/// Tin tới đủ mọi thứ tự, mỗi tin hai lần: kết cục luôn như nhau, hành trình đủ mặt, tiền một lần.
#[tokio::test]
async fn moi_thu_tu_deu_toi_mot_ket_cuc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 30).await;
        let steps = [
            ("picked_up", "2026-12-20T05:00:00Z"),
            ("in_transit", "2026-12-20T07:00:00Z"),
            ("failed", "2026-12-20T09:00:00Z"),
            ("delivered", "2026-12-21T02:00:00Z"),
        ];
        let mut orders = Vec::new();
        for a in 0..4 {
            for b in (0..4).filter(|b| *b != a) {
                for c in (0..4).filter(|c| ![a, b].contains(c)) {
                    orders.push([a, b, c, 6 - a - b - c]);
                }
            }
        }
        // Lập hết kiện lúc 10 giờ, rồi mọi tin tới ngày hôm sau.
        let mut made = Vec::new();
        for order in &orders {
            made.push((order, store.packed(&store.fake, &pan).await));
        }
        store.app.clock().set(at("2026-12-21T03:00:00Z"));
        for (order, (sold, parcel)) in &made {
            for step in order.iter().chain(order.iter()) {
                let (status, when) = steps[*step];
                let mut one = event(
                    &format!("{}-{step}", id(parcel)),
                    &parcel["tracking_code"],
                    status,
                    when,
                );
                if status == "failed" {
                    one["reason"] = json!("lạ hoắc");
                    one["place"] = json!("Bưu cục Ví Dụ");
                }
                if status == "delivered" {
                    one["collected"] = json!(125_000);
                }
                store.tells(json!([one])).await;
            }
            let seen = store.seen(parcel).await;
            assert_eq!(
                (&seen["status"], &seen["delivered_at"]),
                (&json!("delivered"), &json!("2026-12-21T02:00:00Z")),
                "{order:?}"
            );
            let journey = store.journey(parcel).await;
            assert_eq!(journey.len(), 5, "{order:?}: {journey:?}");
            let sold = store.order_seen(sold).await;
            assert_eq!(
                (&sold["status"], &sold["delivered_at"]),
                (&json!("delivered"), &json!("2026-12-21T02:00:00Z")),
                "{order:?}"
            );
            assert_eq!(minor(&sold["amounts"], "paid_minor"), 125_000, "{order:?}");
        }
        assert_eq!(store.stock_of(&pan).await, (6, 0));
        assert_eq!(audit(&store).await, 24);
    })
    .await
    .unwrap();
}

/// Hãng báo trước cả khi trả lời lệnh đặt: tin chờ, có mã rồi thì làm theo. Tin về mã không ai biết thì sau ba ngày bị bỏ, có lý do.
#[tokio::test]
async fn tin_toi_truoc_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.carrier().set(Mood::LostAnswer);
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T06:00:00Z"));
        store
            .tells(json!([
                event("1", &json!("FK000001"), "picked_up", "2026-12-20T05:00:00Z"),
                event("2", &json!("LA999"), "picked_up", "2026-12-20T05:00:00Z")
            ]))
            .await;
        let (_, page) =
            call(&store, "reader", "GET", "/shipping/updates?state=waiting", None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 2);
        store.carrier().set(Mood::Kind);
        pass(&store, Duration::from_mins(20)).await;
        assert_eq!(store.seen(&parcel).await["status"], "picked_up");
        assert_eq!(store.order_seen(&order).await["status"], "shipped");
        pass(&store, Duration::from_days(4)).await;
        let (_, page) =
            call(&store, "reader", "GET", "/shipping/updates?state=refused", None).await;
        assert_eq!(
            (&page["data"][0]["tracking_code"], &page["data"][0]["problem"]),
            (&json!("LA999"), &json!("shipping.tracking_code_unknown"))
        );
        let (_, page) = call(
            &store,
            "reader",
            "GET",
            &format!("/shipping/updates?parcel_id={}", id(&parcel)),
            None,
        )
        .await;
        assert_eq!(page["data"][0]["state"], "applied");
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Địa chỉ sai, chữ ký sai, thân hỏng: bị từ chối, không để lại gì.
#[tokio::test]
async fn tin_gia() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let hook = store.hook().await;
        let me = store.default_tenant().id();
        let news =
            json!([event("1", &parcel["tracking_code"], "delivered", "2026-12-20T03:00:00Z")]);
        let stranger = TenantId::from_uuid(Uuid::now_v7());
        let (status, answer) = send(&store, &hook, stranger, &news).await;
        assert_eq!((status.as_u16(), answer["code"].as_str()), (401, Some("inbound.refused")));
        let body = json!({"updates": news}).to_string().into_bytes();
        let (status, _) = send_raw(&store, &hook, "", body.clone()).await;
        assert_eq!(status.as_u16(), 401);
        let mut changed = body.clone();
        changed.push(b' ');
        let (status, _) = send_raw(&store, &hook, &sign(me, &body), changed).await;
        assert_eq!(status.as_u16(), 401, "chữ ký phủ từng byte");
        let (status, _) = send_raw(&store, &hook, &sign(me, b"{"), b"{".to_vec()).await;
        assert_eq!(status.as_u16(), 400, "ký đúng mà không đọc được");
        // Đổi một chữ của địa chỉ, tên hãng khác, địa chỉ rác.
        let last = if hook.ends_with('0') { "1" } else { "0" };
        let wrong = format!("{}{last}", &hook[..hook.len() - 1]);
        for hook in [
            wrong,
            hook.replace("/fake/", "/ghost/"),
            "/shipping/webhooks/fake/rac".to_owned(),
            format!("/shipping/webhooks/fake/{}", "a".repeat(64)),
        ] {
            let (status, answer) = send(&store, &hook, me, &news).await;
            // Hãng không có thì là một đường dẫn không có.
            let code =
                if hook.contains("/ghost/") { "not_found" } else { "inbound.webhook_unknown" };
            assert_eq!((status.as_u16(), answer["code"].as_str()), (404, Some(code)), "{hook}");
        }
        assert_eq!(store.seen(&parcel).await["status"], "waiting");
        let (_, page) = call(&store, "reader", "GET", "/shipping/updates", None).await;
        assert_eq!(page["data"], json!([]));
        // Tin thử của hãng (không có cập nhật nào) thì nhận.
        store.tells(json!([])).await;
    })
    .await
    .unwrap();
}

/// Hãng báo hàng đã về hay mất: đơn chưa đóng tới khi có người xem hàng và nói còn bán được không.
#[tokio::test]
async fn hang_bao_hang_da_ve() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-22T06:00:00Z"));
        let code = &parcel["tracking_code"];
        store
            .tells(json!([
                event("1", code, "picked_up", "2026-12-20T05:00:00Z"),
                event("2", code, "returned", "2026-12-22T05:00:00Z")
            ]))
            .await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], &seen["settled"]), (&json!("returned"), &json!(false)));
        assert_eq!(store.order_seen(&order).await["status"], "shipped");
        assert_eq!(store.stock_of(&pan).await, (8, 0));
        let done = store.say(&parcel, json!({"status": "returned", "restock": true})).await;
        assert_eq!(done["settled"], true);
        assert_eq!(store.order_seen(&order).await["delivery_status"], "undelivered");
        assert_eq!(store.stock_of(&pan).await, (9, 0));
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Tự gõ mã vận đơn đã đặt ở trang của hãng: không đặt lần nữa, vẫn nghe tin của mã đó; một mã không ở hai kiện.
#[tokio::test]
async fn ma_go_tay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        let body = json!({"order_id": order["id"], "tracking_code": "tay 001"});
        let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        assert_eq!((&parcel["booking"], store.carrier().calls("book")), (&json!("booked"), 0));
        let other = store.order(&store.fake, &pan).await;
        let body = json!({"order_id": other["id"], "tracking_code": "TAY001"});
        refused(
            &store,
            "boss",
            "POST",
            "/shipping/parcels",
            Some(body),
            (409, "shipping.tracking_code_taken"),
        )
        .await;
        store.app.clock().set(at("2026-12-20T06:00:00Z"));
        store
            .tells(json!([event("1", &json!("TAY001"), "in_transit", "2026-12-20T05:00:00Z")]))
            .await;
        assert_eq!(store.seen(&parcel).await["status"], "in_transit");
        // Hãng lại trả đúng mã đó cho kiện khác: mã của hãng là thật, còn kiện có mã gõ tay thì người phải xem lại.
        store.carrier().0.lock().unwrap().next_code = Some("TAY001".to_owned());
        let twin = store.pack(&other).await;
        assert_eq!((&twin["booking"], &twin["problem"]), (&json!("booked"), &Value::Null));
        let typed = store.seen(&parcel).await;
        assert_eq!(typed["problem"], "shipping.tracking_code_taken");
        store
            .tells(json!([event("2", &json!("TAY001"), "in_transit", "2026-12-20T05:30:00Z")]))
            .await;
        assert_eq!(store.seen(&twin).await["status"], "in_transit");
        // Sửa mã gõ nhầm: hết vướng.
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let fixed = json!({"tracking_code": "TAY002"});
        let fixed = ok(&store, "boss", "PATCH", &uri, Some(fixed)).await;
        assert_eq!((&fixed["problem"], &fixed["tracking_code"]), (&Value::Null, &json!("TAY002")));
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Giờ của hãng chạy trước giờ máy chủ, hay chạy trước lúc hàng đi: không làm hỏng đơn.
#[tokio::test]
async fn gio_cua_hang_lech() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        let code = &parcel["tracking_code"];
        store.app.clock().set(at("2026-12-20T06:00:00Z"));
        store.tells(json!([event("1", code, "picked_up", "2026-12-20T13:00:00Z")])).await;
        assert_eq!(store.seen(&parcel).await["picked_up_at"], "2026-12-20T06:00:00Z");
        store.app.clock().set(at("2026-12-20T08:00:00Z"));
        store.tells(json!([event("2", code, "delivered", "2026-12-20T05:55:00Z")])).await;
        let (seen, sold) = (store.seen(&parcel).await, store.order_seen(&order).await);
        assert_eq!(
            (&seen["status"], &sold["status"]),
            (&json!("delivered"), &json!("delivered")),
            "{seen}"
        );
        assert_eq!(seen["problem"], Value::Null);
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}
