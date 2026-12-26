//! Vòng đời đơn: mỗi bước đúng lúc, đúng quyền, ghi lịch sử và phát event; hàng ra vào kho theo.

use super::*;

async fn history(store: &Store, order: &Value) -> Vec<String> {
    let uri = format!("/orders/{}/history?order=asc&limit=200", id(order));
    let (_, page) = call(store, "boss", "GET", &uri, None).await;
    page["data"].as_array().unwrap().iter().map(|row| text(&row["action"])).collect()
}

#[tokio::test]
async fn tu_dat_toi_hoan_tat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 5).await;
        let (order, _) = store.guest_buys(&[(&pan, 2)], json!({})).await;
        let after = store.step(&order, "confirm").await;
        assert_eq!((&after["status"], &after["expires_at"]), (&json!("confirmed"), &Value::Null));
        store.step(&order, "prepare").await;
        assert_eq!(store.stock_of(&pan).await, (5, 2, 3));
        let after = store.step(&order, "ship").await;
        assert_eq!(
            (&after["status"], &after["delivery_status"], &after["stock"]),
            (&json!("shipped"), &json!("in_transit"), &json!("committed"))
        );
        assert_eq!(store.stock_of(&pan).await, (3, 0, 3));
        store.step(&order, "deliver").await;
        let uri = format!("/orders/{}/complete", id(&order));
        refused(&store, "boss", "POST", &uri, None, (409, "orders.not_paid")).await;
        let cash = json!({"key": "thu-ho", "method": "cod", "amount_minor": 246_000});
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(cash)).await;
        let after = store.step(&order, "complete").await;
        assert_eq!(
            (&after["status"], &after["payment_status"]),
            (&json!("completed"), &json!("paid"))
        );
        assert_eq!(
            history(&store, &order).await,
            ["placed", "confirmed", "preparing", "shipped", "delivered", "payment", "completed"]
        );
        // Làm lại một bước đã qua: không thêm gì; bước lùi: lỗi nói trạng thái.
        let uri = format!("/orders/{}/cancel", id(&order));
        let body = Some(json!({"reason": "other"}));
        let answer =
            refused(&store, "boss", "POST", &uri, body, (409, "orders.wrong_status")).await;
        assert!(text(&answer["detail"]).contains("`completed`"), "{answer}");
        store.step(&order, "complete").await;
        assert_eq!(history(&store, &order).await.len(), 7);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mỗi trạng thái chỉ nhận đúng các bước của nó.
#[tokio::test]
async fn bang_chuyen_trang_thai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 99).await;
        // (đi tới trạng thái này bằng, những bước đi được từ đó hay đã ở đó)
        let table: [(&[&str], &[&str]); 7] = [
            (&[], &["confirm", "cancel"]),
            (&["confirm"], &["confirm", "prepare", "ship", "cancel"]),
            (&["confirm", "prepare"], &["prepare", "ship", "cancel"]),
            (&["confirm", "ship"], &["ship", "deliver", "undeliver"]),
            (&["confirm", "ship", "deliver"], &["deliver", "complete"]),
            (&["confirm", "ship", "deliver", "complete"], &["deliver", "complete"]),
            (&["cancel"], &["cancel"]),
        ];
        let steps = ["confirm", "prepare", "ship", "deliver", "undeliver", "complete", "cancel"];
        for (path, allowed) in table {
            // Trần số đơn đếm theo giờ.
            store.clock().advance(Duration::from_hours(1));
            for step in steps {
                let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
                store.pays(&order, 138_000).await;
                store.steps(&order, path).await;
                let body = match step {
                    "undeliver" => Some(json!({"restock": true})),
                    "cancel" => Some(json!({"reason": "other"})),
                    "ship" | "deliver" => Some(json!({})),
                    _ => None,
                };
                let uri = format!("/orders/{}/{step}", id(&order));
                let (status, answer) = call(&store, "boss", "POST", &uri, body).await;
                let place = format!("{path:?} → {step}: {answer}");
                if allowed.contains(&step) {
                    assert!(status.is_success(), "{place}");
                } else {
                    assert_eq!(answer["code"], "orders.wrong_status", "{place}");
                }
            }
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Người mua huỷ được tới khi cửa hàng bắt đầu chuẩn bị; cửa hàng tới khi hàng rời kho. Hàng về lại kho.
#[tokio::test]
async fn ai_huy_toi_luc_nao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let why = || Some(json!({"reason": "changed_mind"}));
        let mine = store.buys("lan", &[(&pan, 1)], json!({})).await;
        store.step(&mine, "confirm").await;
        let uri = format!("/orders/me/{}/cancel", id(&mine));
        for _ in 0..2 {
            let after = ok(&store, "lan", "POST", &uri, why()).await;
            assert_eq!((&after["status"], &after["cancel_reason"]), (&json!("cancelled"), &json!("changed_mind")));
        }
        assert_eq!(store.stock_of(&pan).await, (9, 0, 9));
        let late = store.buys("lan", &[(&pan, 1)], json!({})).await;
        store.steps(&late, &["confirm", "prepare"]).await;
        let uri = format!("/orders/me/{}", id(&late));
        assert_eq!(ok(&store, "lan", "GET", &uri, None).await["can_cancel"], json!(false));
        refused(&store, "lan", "POST", &format!("{uri}/cancel"), why(), (409, "orders.wrong_status")).await;
        store.step(&late, "cancel").await;
        // Khách vãng lai huỷ bằng số và mã.
        let (order, key) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let body = json!({"order": {"number": order["number"], "access_key": key}, "cancel": {"reason": "too_slow"}});
        ok(&store, "", "POST", "/orders/guest/cancel", Some(body)).await;
        // Lý do của nhân viên không dùng được cho người mua.
        let again = store.buys("lan", &[(&pan, 1)], json!({})).await;
        let uri = format!("/orders/me/{}/cancel", id(&again));
        let body = Some(json!({"reason": "suspicious"}));
        refused(&store, "lan", "POST", &uri, body, (422, "validation_failed")).await;
        store.step(&again, "cancel").await;
        assert_eq!(store.stock_of(&pan).await, (9, 0, 9));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Không ai trả lời, không ai trả tiền: đơn tự huỷ và nhả hàng. Đã trả tiền thì không tự huỷ. Hết hạn được dời.
#[tokio::test]
async fn het_han_thi_tu_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let transfer = json!({"payment_method": "bank_transfer"});
        let (cash, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let (unpaid, _) = store.guest_buys(&[(&pan, 1)], transfer.clone()).await;
        let (paid, _) = store.guest_buys(&[(&pan, 1)], transfer.clone()).await;
        let (longer, _) = store.guest_buys(&[(&pan, 1)], transfer).await;
        assert!(unpaid["bank_instructions"].is_string());
        // Đơn chuyển khoản chưa trả tiền thì chưa chuẩn bị được, dù đã nhận đơn.
        store.steps(&unpaid, &["confirm"]).await;
        for step in ["prepare", "ship"] {
            let uri = format!("/orders/{}/{step}", id(&unpaid));
            refused(&store, "boss", "POST", &uri, Some(json!({})), (409, "orders.not_paid")).await;
        }
        store.pays(&paid, 138_000).await;
        let until = json!({"until": "2026-12-25T00:00:00Z"});
        ok(&store, "boss", "POST", &format!("/orders/{}/extend", id(&longer)), Some(until)).await;
        let status = async |order: &Value| text(&store.seen(order).await["status"]);
        pass(&store, Duration::from_hours(25)).await;
        assert_eq!(
            (status(&cash).await, status(&unpaid).await),
            ("pending".into(), "cancelled".into())
        );
        assert_eq!(
            (status(&paid).await, status(&longer).await),
            ("pending".into(), "pending".into())
        );
        assert_eq!(store.seen(&unpaid).await["cancel_reason"], "expired");
        pass(&store, Duration::from_hours(48)).await;
        assert_eq!(
            (status(&cash).await, status(&longer).await),
            ("cancelled".into(), "pending".into())
        );
        store.clock().set(at("2026-12-25T01:00:00Z"));
        drain(&store).await;
        assert_eq!(
            (status(&paid).await, status(&longer).await),
            ("pending".into(), "cancelled".into())
        );
        assert_eq!(store.stock_of(&pan).await, (9, 1, 8), "chỉ đơn đã trả tiền còn giữ hàng");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đơn đã trả tiền để lâu bao nhiêu thì hàng vẫn được giữ.
#[tokio::test]
async fn don_da_nhan_giu_hang_khong_han() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 1).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&order, "confirm").await;
        pass(&store, Duration::from_days(60)).await;
        assert_eq!(store.stock_of(&pan).await, (1, 1, 0));
        store.steps(&order, &["prepare", "ship", "deliver"]).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Không giao được: đơn huỷ, không phát sinh thuế; hàng còn tốt thì về kho, hỏng thì không.
#[tokio::test]
async fn khong_giao_duoc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        for (restock, left) in [(true, 9), (false, 8)] {
            let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
            store.steps(&order, &["confirm", "ship"]).await;
            let uri = format!("/orders/{}/undeliver", id(&order));
            for _ in 0..2 {
                let after =
                    ok(&store, "boss", "POST", &uri, Some(json!({"restock": restock}))).await;
                assert_eq!(
                    (&after["status"], &after["delivery_status"]),
                    (&json!("cancelled"), &json!("undelivered"))
                );
            }
            drain(&store).await;
            assert_eq!(store.stock_of(&pan).await, (left, 0, left));
            assert_eq!(store.seen(&order).await["amounts"]["tax_final"], json!(false));
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hàng của đơn bị người khác lấy mất (điều chỉnh kho): đơn báo thiếu, không xác nhận hay giao được, giữ lại được khi hàng về.
#[tokio::test]
async fn thieu_hang_giua_chung() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 1).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        // Kho nhả lần giữ sau lưng đơn (hết hạn ở kho), và món cuối bán cho người khác.
        let inventory = store.api::<dyn Inventory>().unwrap();
        let key = format!("{}:1", id(&order));
        let tenant = store.default_tenant();
        inventory.release(&tenant, Actor::system(), HoldKey::new("orders", &key)).await.unwrap();
        let (other, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&order, "confirm").await;
        drain(&store).await;
        let seen = store.seen(&order).await;
        assert_eq!((&seen["status"], &seen["stock"]), (&json!("confirmed"), &json!("short")));
        let (_, short) = call(&store, "boss", "GET", "/orders?stock_short=true", None).await;
        assert_eq!(short["data"].as_array().unwrap().len(), 1);
        let uri = format!("/orders/{}", id(&order));
        let body = Some(json!({}));
        refused(
            &store,
            "boss",
            "POST",
            &format!("{uri}/ship"),
            body,
            (409, "orders.not_enough_stock"),
        )
        .await;
        let after = store.step(&order, "hold-goods").await;
        assert_eq!(after["stock"], "short");
        store.receive(&pan, 1).await;
        let after = store.step(&order, "hold-goods").await;
        assert_eq!(after["stock"], "held");
        store.steps(&order, &["ship"]).await;
        store.steps(&other, &["confirm", "ship"]).await;
        assert_eq!(store.stock_of(&pan).await, (0, 0, 0));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đơn đã giao, đã trả tiền, hết hạn trả hàng thì tự đóng; còn yêu cầu trả hàng thì không.
#[tokio::test]
async fn tu_dong_don_cu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let quiet = store.buys("lan", &[(&pan, 1)], json!({})).await;
        let asked = store.buys("lan", &[(&pan, 1)], json!({})).await;
        for order in [&quiet, &asked] {
            store.steps(order, &["confirm", "ship", "deliver"]).await;
            store.pays(order, 138_000).await;
        }
        let part = asked["lines"][0]["parts"][0]["id"].clone();
        let back =
            json!({"key": "1", "reason": "damaged", "lines": [{"part_id": part, "quantity": 1}]});
        ok(&store, "lan", "POST", &format!("/orders/me/{}/returns", id(&asked)), Some(back)).await;
        pass(&store, Duration::from_days(29)).await;
        assert_eq!(store.seen(&quiet).await["status"], "delivered");
        pass(&store, Duration::from_days(3)).await;
        assert_eq!(store.seen(&quiet).await["status"], "completed");
        assert_eq!(store.seen(&asked).await["status"], "delivered");
        audit(&store).await;
    })
    .await
    .unwrap();
}
