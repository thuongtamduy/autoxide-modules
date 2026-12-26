//! Trả hàng: xin, duyệt, nhận về, hoàn đúng số đã bán, không trả quá số đã mua.

use super::*;

/// Đơn của `lan` ba chảo hai cốc, giảm 10%, đã giao, đã trả tiền.
async fn sold(store: &Store) -> (Value, String, String) {
    let (pan, cup) = (store.goods("CHAO", 33_333, 9).await, store.goods("COC", 54_000, 9).await);
    let order = store.buys("lan", &[(&pan, 3), (&cup, 2)], json!({})).await;
    let uri = format!("/orders/{}/lower-price", id(&order));
    let less = json!({"discount": {"percent": "10", "label": "Khách quen"}});
    let total = minor(&ok(store, "boss", "POST", &uri, Some(less)).await, "total_minor");
    store.steps(&order, &["confirm", "ship", "deliver"]).await;
    store.pays(&order, total).await;
    let order = store.seen(&order).await;
    (order, pan, cup)
}

fn part(order: &Value, line: usize) -> Value {
    order["lines"][line]["parts"][0]["id"].clone()
}

async fn asks(store: &Store, order: &Value, key: &str, reason: &str, lines: Value) -> (u16, Value) {
    let body = json!({"key": key, "reason": reason, "lines": lines});
    let uri = format!("/orders/me/{}/returns", id(order));
    let (status, answer) = call(store, "lan", "POST", &uri, Some(body)).await;
    (status.as_u16(), answer)
}

#[tokio::test]
async fn xin_duyet_nhan_hoan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (order, pan, _) = sold(&store).await;
        // 3 × 33.333 giảm 10% = 89.999 (phần lẻ theo cách chia); trả hai cái rồi trả nốt cái thứ ba thì đủ đúng cả dòng.
        let line = minor(&order["lines"][0], "total_minor");
        let one = json!([{"part_id": part(&order, 0), "quantity": 2}]);
        let (status, answer) = asks(&store, &order, "1", "damaged", one.clone()).await;
        assert_eq!(status, 200, "{answer}");
        let back = answer["data"]["returns"][0].clone();
        assert_eq!((&back["status"], &back["by_buyer"]), (&json!("requested"), &json!(true)));
        // Gửi lại cùng khoá: không thành hai yêu cầu.
        let (_, again) = asks(&store, &order, "1", "damaged", one).await;
        assert_eq!(again["data"]["returns"].as_array().unwrap().len(), 1);
        // Cùng khoá mà xin thứ khác: lỗi, không lặng lẽ trả về yêu cầu cũ.
        let other = json!([{"part_id": part(&order, 1), "quantity": 1}]);
        let (_, answer) = asks(&store, &order, "1", "damaged", other).await;
        assert_eq!(answer["code"], "orders.return_key_reused");
        // Đang xin hai thì chỉ còn một để xin.
        let (status, answer) =
            asks(&store, &order, "2", "damaged", json!([{"part_id": part(&order, 0), "quantity": 2}])).await;
        assert_eq!((status, problems(&answer)), (422, vec!["lines.0.quantity:range".into()]));

        let uri = format!("/orders/returns/{}", id(&back));
        ok(&store, "boss", "POST", &format!("{uri}/approve"), Some(json!({"answer": "Gửi về kho 1"}))).await;
        let before = store.stock_of(&pan).await;
        for _ in 0..2 {
            ok(&store, "boss", "POST", &format!("{uri}/receive"), Some(json!({}))).await;
        }
        assert_eq!(store.stock_of(&pan).await, (before.0 + 2, 0, before.2 + 2));
        let seen = store.seen(&order).await;
        assert_eq!(seen["delivery_status"], "partially_returned");
        let first = minor(&seen["amounts"], "refund_due_minor");
        let (_, answer) =
            asks(&store, &order, "3", "damaged", json!([{"part_id": part(&order, 0), "quantity": 1}])).await;
        let last = answer["data"]["returns"][1].clone();
        let uri = format!("/orders/returns/{}/receive", id(&last));
        let broken = json!({"lines": [{"id": last["lines"][0]["id"], "quantity": 1, "restock": false}]});
        ok(&store, "boss", "POST", &uri, Some(broken)).await;
        assert_eq!(store.stock_of(&pan).await.0, before.0 + 2, "hàng hỏng không về kho");
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "refund_due_minor"), line);
        assert!(first < line);
        let refund = json!({"key": "h", "method": "bank_transfer", "amount_minor": line, "reference": "HT1", "return_id": id(&back)});
        ok(&store, "boss", "POST", &format!("/orders/{}/refunds", id(&order)), Some(refund)).await;
        let seen = store.seen(&order).await;
        assert_eq!(seen["payment_status"], "partially_refunded");
        assert_eq!(minor(&seen["amounts"], "refund_due_minor"), 0);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Trả hết mọi thứ và cả phí giao: hoàn đúng từng đồng số đã trả.
#[tokio::test]
async fn tra_het_thi_hoan_het() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (order, _, _) = sold(&store).await;
        for (key, line, quantity) in [("1", 0, 3), ("2", 1, 1), ("3", 1, 1)] {
            let lines = json!([{"part_id": part(&order, line), "quantity": quantity}]);
            let body =
                json!({"order_id": id(&order), "key": key, "reason": "defective", "lines": lines});
            let back = ok(&store, "boss", "POST", "/orders/returns", Some(body)).await;
            assert_eq!(back["by_buyer"], json!(false));
            // Phí giao xin hoàn mỗi lần, nhưng chỉ tính một lần.
            let uri = format!("/orders/returns/{}/receive", id(&back));
            ok(&store, "boss", "POST", &uri, Some(json!({"refund_shipping": true}))).await;
        }
        let seen = store.seen(&order).await;
        let amounts = &seen["amounts"];
        assert_eq!(minor(amounts, "returned_minor"), minor(amounts, "total_minor"));
        assert_eq!(minor(amounts, "refund_due_minor"), minor(amounts, "paid_minor"));
        assert_eq!(seen["delivery_status"], "returned");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hạn trả theo lý do; đổi ý chỉ khi cửa hàng nhận. Rút lại và từ chối đều đóng yêu cầu.
#[tokio::test]
async fn han_tra_theo_ly_do() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = store.buys("lan", &[(&pan, 2)], json!({})).await;
        let one = |order: &Value| json!([{"part_id": part(order, 0), "quantity": 1}]);
        let (_, answer) = asks(&store, &order, "som", "damaged", one(&order)).await;
        assert_eq!(answer["code"], "orders.wrong_status", "chưa giao thì chưa trả được");
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let (_, answer) = asks(&store, &order, "y", "changed_mind", one(&order)).await;
        assert_eq!(answer["code"], "orders.return_too_late");
        let uri = format!("/orders/settings/{}", root(&store).as_uuid());
        ok(&store, "boss", "PUT", &uri, Some(json!({"return_days": 7}))).await;
        let mine = format!("/orders/me/{}", id(&order));
        let windows = ok(&store, "lan", "GET", &mine, None).await["return_windows"].clone();
        let windows = windows.as_array().unwrap().iter();
        let of = |name: &str| {
            windows.clone().find(|one| one["reason"] == name).unwrap()["until"].clone()
        };
        assert_eq!(of("changed_mind"), "2026-12-27T03:00:00Z");
        assert_eq!(of("damaged"), "2027-01-19T03:00:00Z");
        let (status, answer) = asks(&store, &order, "y", "changed_mind", one(&order)).await;
        assert_eq!(status, 200, "{answer}");
        let back = answer["data"]["returns"][0].clone();
        let withdraw = format!("{mine}/returns/{}/withdraw", id(&back));
        for _ in 0..2 {
            let after = ok(&store, "lan", "POST", &withdraw, None).await;
            assert_eq!(after["returns"][0]["status"], "withdrawn");
        }
        let uri = format!("/orders/returns/{}", id(&back));
        for (what, body) in
            [("approve", json!({})), ("receive", json!({})), ("reject", json!({"answer": "x"}))]
        {
            let expected = (409, "orders.return_closed");
            refused(&store, "boss", "POST", &format!("{uri}/{what}"), Some(body), expected).await;
        }
        store.clock().advance(Duration::from_days(8));
        let (_, answer) = asks(&store, &order, "muon", "changed_mind", one(&order)).await;
        assert_eq!(answer["code"], "orders.return_too_late");
        let (status, answer) = asks(&store, &order, "hong", "damaged", one(&order)).await;
        assert_eq!(status, 200, "{answer}");
        let uri = format!("/orders/returns/{}/reject", id(&answer["data"]["returns"][1]));
        let blank = refused(
            &store,
            "boss",
            "POST",
            &uri,
            Some(json!({"answer": " "})),
            (422, "validation_failed"),
        );
        blank.await;
        let after =
            ok(&store, "boss", "POST", &uri, Some(json!({"answer": "Hàng đã qua sử dụng"}))).await;
        assert_eq!(
            (&after["status"], &after["answer"]),
            (&json!("rejected"), &json!("Hàng đã qua sử dụng"))
        );
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Cửa hàng hứa bảy ngày lúc đặt rồi đổi ý: lời hứa vẫn còn trên đơn.
#[tokio::test]
async fn hua_luc_dat_thi_giu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let uri = format!("/orders/settings/{}", root(&store).as_uuid());
        ok(&store, "boss", "PUT", &uri, Some(json!({"return_days": 7}))).await;
        let order = store.buys("lan", &[(&pan, 2)], json!({})).await;
        ok(&store, "boss", "PUT", &uri, Some(json!({"return_days": 0}))).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let one = json!([{"part_id": part(&order, 0), "quantity": 1}]);
        let (status, answer) = asks(&store, &order, "y", "changed_mind", one).await;
        assert_eq!(status, 200, "{answer}");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Phần của đơn khác, hàng về nhiều hơn xin, không gì về: đều bị từ chối. Về ít hơn xin thì tính đúng số về.
#[tokio::test]
async fn dem_hang_ve() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = store.buys("lan", &[(&pan, 3)], json!({})).await;
        let other = store.buys("lan", &[(&pan, 1)], json!({})).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let (status, answer) = asks(
            &store,
            &order,
            "1",
            "damaged",
            json!([{"part_id": part(&other, 0), "quantity": 1}]),
        )
        .await;
        assert_eq!((status, problems(&answer)), (422, vec!["lines.0.part_id:not_found".into()]));
        let (_, answer) = asks(
            &store,
            &order,
            "2",
            "damaged",
            json!([{"part_id": part(&order, 0), "quantity": 3}]),
        )
        .await;
        let back = answer["data"]["returns"][0].clone();
        let uri = format!("/orders/returns/{}/receive", id(&back));
        let came = |count: i64| {
            Some(json!({"lines": [{"id": back["lines"][0]["id"], "quantity": count}]}))
        };
        for wrong in [4, 0, -1] {
            refused(&store, "boss", "POST", &uri, came(wrong), (422, "validation_failed")).await;
        }
        let after = ok(&store, "boss", "POST", &uri, came(2)).await;
        assert_eq!((minor(&after, "total_minor"), minor(&after, "tax_minor")), (216_000, 16_000));
        // Chưa trả tiền: hàng trả lại chỉ làm bớt nợ.
        let seen = store.seen(&order).await;
        assert_eq!(
            (minor(&seen["amounts"], "due_minor"), minor(&seen["amounts"], "refund_due_minor")),
            (138_000, 0)
        );
        audit(&store).await;
    })
    .await
    .unwrap();
}
