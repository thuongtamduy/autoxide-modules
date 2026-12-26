//! Kiện hàng: lập từ đơn, đi từng bước, đơn và kho đi theo, ngày giao thật quyết mức thuế.

use super::*;

const PARCELS: &str = "/shipping/parcels";

#[tokio::test]
async fn di_het_duong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        assert_eq!(text(&parcel["number"]), format!("{}-1", text(&order["number"])));
        assert_eq!(
            (&parcel["status"], &parcel["booking"], &parcel["kind"]),
            (&json!("waiting"), &json!("none"), &json!("own"))
        );
        assert_eq!((minor(&parcel, "cash_minor"), minor(&parcel, "weight_grams")), (130_000, 500));
        assert_eq!(
            (&parcel["expected_from"], &parcel["expected_to"]),
            (&json!("2026-12-21"), &json!("2026-12-23"))
        );
        assert_eq!(
            (&parcel["lines"][0]["sku"], &parcel["lines"][0]["quantity"]),
            (&json!("CHAO"), &json!(1))
        );
        // Lập lại: vẫn kiện đó.
        assert_eq!(id(&store.pack(&order).await), id(&parcel));
        assert_eq!(store.stock_of(&pan).await, (9, 1));

        store.app.clock().set(at("2026-12-21T02:00:00Z"));
        let left = store.say(&parcel, json!({"status": "picked_up"})).await;
        assert_eq!(
            (&left["picked_up_at"], &left["expected_to"]),
            (&json!("2026-12-21T02:00:00Z"), &json!("2026-12-24"))
        );
        assert_eq!(store.stock_of(&pan).await, (8, 0), "hàng rời kho khi được lấy");
        let seen = store.order_seen(&order).await;
        assert_eq!(seen["status"], "shipped");
        store.app.clock().advance(Duration::from_hours(3));
        store.say(&parcel, json!({"status": "in_transit"})).await;
        store.app.clock().advance(Duration::from_hours(5));
        let missed = store
            .say(
                &parcel,
                json!({"status": "failed", "reason": "recipient_absent", "note": "hẹn mai"}),
            )
            .await;
        assert_eq!(
            (&missed["reason"], &missed["attempts"]),
            (&json!("recipient_absent"), &json!(1))
        );
        store.app.clock().advance(Duration::from_hours(20));
        let done =
            store.say(&parcel, json!({"status": "delivered", "collected_minor": 130_000})).await;
        assert_eq!(
            (&done["status"], &done["reason"], &done["settled"]),
            (&json!("delivered"), &Value::Null, &json!(false))
        );
        let seen = store.order_seen(&order).await;
        assert_eq!(
            (&seen["status"], &seen["delivered_at"]),
            (&json!("delivered"), &json!("2026-12-22T06:00:00Z"))
        );
        assert_eq!(minor(&seen["amounts"], "paid_minor"), 130_000);
        assert_eq!(
            store.journey(&parcel).await,
            ["waiting", "picked_up", "in_transit", "failed", "delivered"]
        );
        // Nhắc lại thì không có gì thêm; đã giao rồi thì không đi đâu nữa.
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "delivered"})).await;
        store
            .cannot_say(&parcel, json!({"status": "returning"}), (409, "shipping.wrong_status"))
            .await;
        assert_eq!(store.journey(&parcel).await.len(), 5);
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Nhân viên bấm thẳng "đã giao" và nêu ngày giao thật: đơn nhận đủ hai bước, hàng rời kho, đúng ngày.
#[tokio::test]
async fn nhay_thang_toi_da_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.app.clock().set(at("2026-12-23T03:00:00Z"));
        store
            .cannot_say(
                &parcel,
                json!({"status": "delivered", "at": "2026-12-23T04:00:00Z"}),
                (422, "validation_failed"),
            )
            .await;
        let answer = store
            .cannot_say(
                &parcel,
                json!({"status": "delivered", "at": "2026-12-19T04:00:00Z"}),
                (422, "validation_failed"),
            )
            .await;
        assert_eq!(problems(&answer), ["at:before_order"]);
        assert_eq!(store.seen(&parcel).await["status"], "waiting");
        assert_eq!(store.stock_of(&pan).await, (9, 1), "đơn từ chối thì không có gì xảy ra");
        let done =
            store.say(&parcel, json!({"status": "delivered", "at": "2026-12-21T09:30:00Z"})).await;
        assert_eq!(done["delivered_at"], "2026-12-21T09:30:00Z");
        assert_eq!(store.order_seen(&order).await["delivered_at"], "2026-12-21T09:30:00Z");
        assert_eq!(store.stock_of(&pan).await, (8, 0));
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Thuế theo ngày giao THẬT: giảm 2% hết ngày 31/12/2026 (giờ Việt Nam). Cùng ghi vào ngày 2/1, kiện giao 31/12 chịu 8%, kiện giao 1/1 chịu 10%.
#[tokio::test]
async fn thue_theo_ngay_giao_that() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (old, first) = store.packed(&store.own, &pan).await;
        let (new, second) = store.packed(&store.own, &pan).await;
        store.app.clock().set(at("2026-12-30T03:00:00Z"));
        store.say(&first, json!({"status": "picked_up"})).await;
        store.say(&second, json!({"status": "picked_up"})).await;
        store.app.clock().set(at("2027-01-02T03:00:00Z"));
        store.say(&first, json!({"status": "delivered", "at": "2026-12-31T16:59:59Z"})).await;
        store.say(&second, json!({"status": "delivered", "at": "2026-12-31T17:00:00Z"})).await;
        let rates = async |order: &Value| {
            let seen = store.order_seen(order).await;
            text(&seen["lines"][0]["parts"][0]["tax_rate"])
        };
        assert_eq!((rates(&old).await.as_str(), rates(&new).await.as_str()), ("8%", "10%"));
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hang_quay_ve() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        for (status, restock, left) in
            [("returned", true, 9), ("returned", false, 8), ("lost", false, 7)]
        {
            let (order, parcel) = store.packed(&store.own, &pan).await;
            store.say(&parcel, json!({"status": "picked_up"})).await;
            store.app.clock().advance(Duration::from_hours(1));
            store.say(&parcel, json!({"status": "returning"})).await;
            store.app.clock().advance(Duration::from_hours(1));
            let answer = store
                .cannot_say(&parcel, json!({"status": status}), (422, "validation_failed"))
                .await;
            assert_eq!(problems(&answer), ["restock:required"]);
            let back = store.say(&parcel, json!({"status": status, "restock": restock})).await;
            assert_eq!((&back["status"], &back["settled"]), (&json!(status), &json!(true)));
            let seen = store.order_seen(&order).await;
            assert_eq!(
                (&seen["status"], &seen["delivery_status"]),
                (&json!("cancelled"), &json!("undelivered"))
            );
            assert_eq!(store.stock_of(&pan).await, (left, 0), "{status} {restock}");
            assert_eq!(store.cash_of(&parcel).await["state"], "void");
            store.app.clock().advance(Duration::from_hours(1));
            store
                .cannot_say(&parcel, json!({"status": "delivered"}), (409, "shipping.wrong_status"))
                .await;
            store.say(&parcel, json!({"status": status, "restock": restock})).await;
        }
        let (_, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "picked_up"})).await;
        let answer = store
            .cannot_say(
                &parcel,
                json!({"status": "lost", "restock": true}),
                (422, "validation_failed"),
            )
            .await;
        assert_eq!(problems(&answer), ["restock:lost"]);
        assert_eq!(audit(&store).await, 4);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_mua_toi_lay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.pickup, &pan).await;
        assert_eq!((&parcel["kind"], &parcel["cash_minor"]), (&json!("pickup"), &json!(100_000)));
        store
            .cannot_say(&parcel, json!({"status": "picked_up"}), (409, "shipping.wrong_status"))
            .await;
        store.say(&parcel, json!({"status": "ready"})).await;
        assert_eq!(store.stock_of(&pan).await, (9, 1), "hàng còn ở cửa hàng");
        store.app.clock().advance(Duration::from_hours(4));
        store.say(&parcel, json!({"status": "delivered", "collected_minor": 100_000})).await;
        assert_eq!(store.order_seen(&order).await["status"], "delivered");
        assert_eq!(store.stock_of(&pan).await, (8, 0));
        // Không tới lấy: huỷ kiện, rồi huỷ đơn.
        let (order, parcel) = store.packed(&store.pickup, &pan).await;
        store.say(&parcel, json!({"status": "ready"})).await;
        ok(
            &store,
            "boss",
            "POST",
            &format!("{PARCELS}/{}/cancel", id(&parcel)),
            Some(json!({"note": "không tới"})),
        )
        .await;
        assert_eq!(store.order_seen(&order).await["status"], "confirmed");
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Huỷ kiện thì đơn còn đó, lập được kiện khác với số khác; đơn chưa nhận, đã xong, không có hàng thì không lập được.
#[tokio::test]
async fn huy_roi_lap_lai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, first) = store.packed(&store.own, &pan).await;
        // Kiện khác khi kiện này còn sống: nói ra kiện đang có.
        let other = json!({"order_id": order["id"], "service_id": store.pickup});
        refused(&store, "boss", "POST", PARCELS, Some(other), (409, "shipping.parcel_exists")).await;
        let cancel = format!("{PARCELS}/{}/cancel", id(&first));
        let gone = ok(&store, "boss", "POST", &cancel, Some(json!({}))).await;
        assert_eq!(gone["status"], "cancelled");
        ok(&store, "boss", "POST", &cancel, Some(json!({}))).await;
        assert_eq!(store.cash_of(&first).await["state"], "void");
        let body = json!({"order_id": order["id"], "carrier_name": "Xe Nhanh", "tracking_code": "xn 01", "weight_grams": 900, "note": "dễ vỡ"});
        let second = ok(&store, "clerk", "POST", PARCELS, Some(body.clone())).await;
        assert!(text(&second["number"]).ends_with("-2"));
        assert_eq!((&second["carrier_name"], &second["weight_grams"]), (&json!("Xe Nhanh"), &json!(900)));
        store.say(&second, json!({"status": "picked_up"})).await;
        refused(&store, "boss", "POST", &format!("{PARCELS}/{}/cancel", id(&second)), Some(json!({})), (409, "shipping.wrong_status")).await;
        // Tên người giao và mã vận đơn sang tới đơn.
        let seen = store.order_seen(&order).await;
        assert!(seen.to_string().contains("Xe Nhanh") && seen.to_string().contains("xn 01"), "{seen}");

        let body = json!({"key": "p", "org_id": root(&store).as_uuid(), "name": "Ada Example", "phone": "0912345678", "lines": [{"variant_id": pan, "quantity": 1}],
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": store.own, "payment_method": "cod"});
        let pending = ok(&store, "boss", "POST", "/orders", Some(body)).await;
        let ask = Some(json!({"order_id": pending["id"]}));
        refused(&store, "boss", "POST", PARCELS, ask, (409, "shipping.order_not_ready")).await;
        let ask = Some(json!({"order_id": Uuid::now_v7()}));
        refused(&store, "boss", "POST", PARCELS, ask, (404, "shipping.order_not_found")).await;
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sua_kien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        let (_, other) = store.packed(&store.own, &pan).await;
        let uri = format!("{PARCELS}/{}", id(&parcel));
        let version = text(&parcel["version"]);
        store.app.clock().advance(Duration::from_secs(1));
        let body = json!({"carrier_name": "Xe Nhanh", "tracking_code": "AB12", "height_mm": 30, "note": "nhẹ tay"});
        let (status, after) = call_at(&store, "clerk", "PATCH", &uri, &version, Some(body)).await;
        assert!(status.is_success(), "{after}");
        let after = &after["data"];
        assert_eq!((&after["tracking_code"], &after["height_mm"], &after["weight_grams"]), (&json!("AB12"), &json!(30), &json!(500)));
        let (status, _) = call_at(&store, "clerk", "PATCH", &uri, &version, Some(json!({"note": "x"}))).await;
        assert_eq!(status.as_u16(), 412);
        let after = ok(&store, "clerk", "PATCH", &uri, Some(json!({"note": ""}))).await;
        assert_eq!((&after["note"], &after["tracking_code"]), (&Value::Null, &json!("AB12")));
        let bad = json!({"weight_grams": 0, "note": "x".repeat(1001)});
        let answer = refused(&store, "clerk", "PATCH", &uri, Some(bad), (422, "validation_failed")).await;
        assert_eq!(problems(&answer).len(), 2, "{answer}");
        // Hai kiện không có hãng cắm vào thì mã gõ tay được trùng: hai xe khác nhau.
        let twin = format!("{PARCELS}/{}", id(&other));
        ok(&store, "clerk", "PATCH", &twin, Some(json!({"tracking_code": "ab12"}))).await;
        let (_, page) = call(&store, "reader", "GET", &format!("{PARCELS}?code=ab%2012"), None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 2);
        store.say(&parcel, json!({"status": "delivered"})).await;
        refused(&store, "clerk", "PATCH", &uri, Some(json!({"tracking_code": "Z"})), (409, "shipping.wrong_status")).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lenh_sai_cua_nhan_vien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        for (body, expected) in [
            (json!({"status": "waiting"}), "status:choice"),
            (json!({"status": "cancelled"}), "status:choice"),
            (json!({"status": "bay"}), "status:choice"),
            (json!({"status": "failed"}), "reason:required"),
            (json!({"status": "failed", "reason": "bận"}), "reason:choice"),
            (json!({"status": "delivered", "reason": "other"}), "reason:only_failed"),
            (
                json!({"status": "picked_up", "collected_minor": 5}),
                "collected_minor:only_delivered",
            ),
            (json!({"status": "delivered", "collected_minor": -5}), "collected_minor:range"),
            (json!({"status": "delivered", "restock": true}), "restock:only_returned"),
        ] {
            let answer = store.cannot_say(&parcel, body.clone(), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [expected], "{body}");
        }
        assert_eq!(store.journey(&parcel).await, ["waiting"]);
        let nobody = json!({"id": Uuid::now_v7()});
        store
            .cannot_say(&nobody, json!({"status": "delivered"}), (404, "shipping.parcel_not_found"))
            .await;
    })
    .await
    .unwrap();
}

/// Đơn chuyển khoản chưa trả tiền không được đi; kiện đứng yên, lỗi nói đúng lý do của đơn, trả tiền rồi thì đi.
#[tokio::test]
async fn don_chua_tra_tien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let body = json!({"key": "b", "org_id": root(&store).as_uuid(), "name": "Ada Example", "phone": "0912345678", "lines": [{"variant_id": pan, "quantity": 1}],
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": store.own, "payment_method": "bank_transfer"});
        let order = ok(&store, "boss", "POST", "/orders", Some(body)).await;
        let uri = format!("/orders/{}", id(&order));
        ok(&store, "boss", "POST", &format!("{uri}/confirm"), None).await;
        let parcel = store.pack(&order).await;
        assert_eq!(parcel["cash_minor"], 0, "chuyển khoản thì không thu gì khi giao");
        store.cannot_say(&parcel, json!({"status": "delivered"}), (409, "orders.not_paid")).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], &seen["problem"]), (&json!("waiting"), &Value::Null));
        let pay = json!({"key": "1", "method": "bank_transfer", "amount_minor": 130_000, "reference": "GD1"});
        ok(&store, "boss", "POST", &format!("{uri}/payments"), Some(pay)).await;
        store.say(&parcel, json!({"status": "delivered"})).await;
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Danh sách: từng bộ lọc, phân trang.
#[tokio::test]
async fn danh_sach() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, one) = store.packed(&store.own, &pan).await;
        store.app.clock().advance(Duration::from_days(1));
        let (_, two) = store.packed(&store.fake, &pan).await;
        store.app.clock().advance(Duration::from_days(1));
        let (_, three) = store.packed(&store.own, &pan).await;
        store.say(&three, json!({"status": "picked_up"})).await;
        store.tells(json!([{"id": "e", "code": two["tracking_code"], "status": "returned", "at": "2026-12-22T01:00:00Z"}])).await;
        let ids = async |query: &str| {
            let (status, page) = call(&store, "reader", "GET", &format!("{PARCELS}?{query}"), None).await;
            assert!(status.is_success(), "{query}: {page}");
            page["data"].as_array().unwrap().iter().map(id).collect::<Vec<_>>()
        };
        let (a, b, c) = (id(&one), id(&two), id(&three));
        assert_eq!(ids("").await, [c.clone(), b.clone(), a.clone()]);
        assert_eq!(ids("order=asc&limit=1").await, [a.as_str()]);
        assert_eq!(ids(&format!("order_id={}", id(&order))).await, [a.as_str()]);
        assert_eq!(ids("status=picked_up").await, [c.as_str()]);
        assert_eq!(ids("carrier=fake").await, [b.as_str()]);
        assert_eq!(ids(&format!("code={}", text(&order["number"]))).await, [a.as_str()]);
        assert_eq!(ids(&format!("code={}", text(&two["tracking_code"]).to_lowercase())).await, [b.as_str()]);
        assert_eq!(ids("unsettled=true").await, [b.as_str()]);
        assert_eq!(ids("problem=true").await, Vec::<String>::new());
        assert_eq!(ids("from=2026-12-21T00:00:00Z&to=2026-12-22T00:00:00Z").await, [b.as_str()]);
        assert_eq!(ids(&format!("org_id={}", root(&store).as_uuid())).await.len(), 3);
        assert_eq!(ids(&format!("org_id={}", Uuid::now_v7())).await.len(), 0);
        refused(&store, "reader", "GET", &format!("{PARCELS}?status=x"), None, (422, "validation_failed")).await;
        let (_, page) = call(&store, "reader", "GET", &format!("{PARCELS}?limit=2"), None).await;
        let cursor = text(&page["pagination"]["next_cursor"]);
        assert_eq!(ids(&format!("limit=2&cursor={cursor}")).await, [a.as_str()]);
    })
    .await
    .unwrap();
}
