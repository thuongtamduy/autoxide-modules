//! Tiền thu hộ: ghi vào đơn đúng một lần, lệch thì có người xem, không bao giờ ghi chồng.

use super::*;

async fn paid(store: &Store, order: &Value) -> i64 {
    minor(&store.order_seen(order).await["amounts"], "paid_minor")
}

#[tokio::test]
async fn bao_lai_khong_ghi_hai_lan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        let code = &parcel["tracking_code"];
        let said = |id: &str, collected: i64| {
            json!([{"id": id, "code": code, "status": "delivered", "at": "2026-12-20T09:00:00Z", "collected": collected}])
        };
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        for event in ["1", "1", "2"] {
            store.tells(said(event, 125_000)).await;
        }
        let cash = store.cash_of(&parcel).await;
        assert_eq!((&cash["state"], &cash["odd"]), (&json!("recorded"), &json!(false)));
        assert_eq!((minor(&cash, "expected_minor"), minor(&cash, "collected_minor")), (125_000, 125_000));
        assert_eq!(paid(&store, &order).await, 125_000);
        // Nhân viên bấm lại đúng số: không thêm gì. Số khác: không ghi, mà cũng không im.
        let uri = format!("/shipping/collections/{}", id(&cash));
        ok(&store, "boss", "POST", &format!("{uri}/record"), Some(json!({"collected_minor": 125_000}))).await;
        let body = json!({"collected_minor": 100_000});
        refused(&store, "boss", "POST", &format!("{uri}/record"), Some(body), (409, "shipping.cash_already_recorded")).await;
        // Hãng báo lại một số khác: đánh dấu, tiền của đơn không đổi.
        store.tells(said("3", 120_000)).await;
        let cash = store.cash_of(&parcel).await;
        assert_eq!((&cash["odd"], &cash["problem"]), (&json!(true), &json!("shipping.cash_reported_twice")));
        assert_eq!((minor(&cash, "collected_minor"), paid(&store, &order).await), (125_000, 125_000));
        let checked = ok(&store, "boss", "POST", &format!("{uri}/check"), Some(json!({"note": "Hãng gửi nhầm bảng kê"}))).await;
        assert_eq!((&checked["odd"], &checked["checked_by"]), (&json!(false), &json!(Uuid::from_u128(BOSS))));
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Thu thiếu, thu không, thu thừa: số thật vào đơn, và khoản đó được đánh dấu.
#[tokio::test]
async fn thu_lech() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        for (collected, state, posted) in
            [(120_000, "recorded", 120_000), (0, "recorded", 0), (999_000, "refused", 0)]
        {
            let (order, parcel) = store.packed(&store.own, &pan).await;
            store.say(&parcel, json!({"status": "delivered", "collected_minor": collected})).await;
            let cash = store.cash_of(&parcel).await;
            assert_eq!(
                (&cash["state"], &cash["odd"]),
                (&json!(state), &json!(true)),
                "{collected}: {cash}"
            );
            assert_eq!(paid(&store, &order).await, posted, "{collected}");
        }
        let (_, page) = call(&store, "reader", "GET", "/shipping/collections?odd=true", None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 3);
        // Thu thừa: đơn không nhận quá số còn nợ. Người ta sửa lại số đúng thì ghi được.
        let (_, page) =
            call(&store, "reader", "GET", "/shipping/collections?state=refused", None).await;
        let wrong = id(&page["data"][0]);
        let uri = format!("/shipping/collections/{wrong}/record");
        let fixed =
            ok(&store, "boss", "POST", &uri, Some(json!({"collected_minor": 130_000}))).await;
        assert_eq!((&fixed["state"], &fixed["odd"]), (&json!("recorded"), &json!(false)));
        assert_eq!(audit(&store).await, 3);
    })
    .await
    .unwrap();
}

/// Nhân viên đã ghi tay tiền COD vào đơn, rồi hãng mới báo: không được thành hai lần tiền.
#[tokio::test]
async fn da_ghi_tay_o_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "picked_up"})).await;
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "delivered"})).await;
        let pay = json!({"key": "tay", "method": "cod", "amount_minor": 130_000});
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(pay)).await;
        store.say(&parcel, json!({"status": "delivered", "collected_minor": 130_000})).await;
        let cash = store.cash_of(&parcel).await;
        assert_eq!((&cash["state"], &cash["odd"]), (&json!("refused"), &json!(true)), "{cash}");
        assert_eq!(paid(&store, &order).await, 130_000);
        assert_eq!(audit(&store).await, 1);

        // Đơn đã đủ tiền trước khi ai báo gì: khoản thu hộ tự đóng.
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "delivered"})).await;
        let pay = json!({"key": "tay", "method": "cod", "amount_minor": 130_000});
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(pay)).await;
        drain(&store).await;
        assert_eq!(store.cash_of(&parcel).await["state"], "void");
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Chỉ ghi được tiền của hàng đã đi; phiên bản của `check`; đầu vào sai.
#[tokio::test]
async fn lenh_cua_nguoi_doi_soat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        let cash = store.cash_of(&parcel).await;
        assert_eq!((&cash["state"], minor(&cash, "expected_minor")), (&json!("open"), 130_000));
        let uri = format!("/shipping/collections/{}", id(&cash));
        let record = format!("{uri}/record");
        let body = |sum: i64| Some(json!({"collected_minor": sum}));
        refused(&store, "boss", "POST", &record, body(1), (409, "shipping.wrong_status")).await;
        store.say(&parcel, json!({"status": "delivered"})).await;
        refused(&store, "boss", "POST", &record, body(-1), (422, "validation_failed")).await;
        let done = ok(&store, "boss", "POST", &record, body(130_000)).await;
        assert_eq!(done["state"], "recorded");
        assert_eq!(paid(&store, &order).await, 130_000);
        store.app.clock().advance(Duration::from_secs(1));
        let check = format!("{uri}/check");
        let old = text(&cash["version"]);
        let (status, _) =
            call_at(&store, "boss", "POST", &check, &old, Some(json!({"note": "x"}))).await;
        assert_eq!(status.as_u16(), 412);
        refused(
            &store,
            "boss",
            "POST",
            &check,
            Some(json!({"note": " "})),
            (422, "validation_failed"),
        )
        .await;
        let nothing = format!("/shipping/collections/{}", Uuid::now_v7());
        refused(&store, "boss", "GET", &nothing, None, (404, "shipping.cash_not_found")).await;
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Hãng chỉ báo tiền, không báo trạng thái; tiền báo của kiện chưa giao vẫn vào đơn đúng một lần.
#[tokio::test]
async fn hang_chi_bao_tien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        let code = &parcel["tracking_code"];
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        store.tells(json!([{"id": "1", "code": code, "status": "delivered", "at": "2026-12-20T09:00:00Z"}])).await;
        assert_eq!(paid(&store, &order).await, 0);
        store.app.clock().advance(Duration::from_days(2));
        store.tells(json!([{"id": "2", "code": code, "status": "", "at": "2026-12-22T09:00:00Z", "collected": 125_000}])).await;
        assert_eq!(paid(&store, &order).await, 125_000);
        assert_eq!(store.cash_of(&parcel).await["state"], "recorded");
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}
