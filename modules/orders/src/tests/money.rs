//! Tiền: ghi tay đúng một lần, không quá số nợ, hoàn không quá số phải hoàn, và không trường nào nhận dữ liệu thẻ.

use super::*;

async fn amounts(store: &Store, order: &Value) -> (i64, i64, i64, i64) {
    let seen = store.seen(order).await["amounts"].clone();
    let of = |name| minor(&seen, name);
    (of("paid_minor"), of("refunded_minor"), of("due_minor"), of("refund_due_minor"))
}

#[tokio::test]
async fn ghi_tien_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        let uri = format!("/orders/{}/payments", id(&order));
        let pay = |key: &str, amount: i64, reference: &str| {
            Some(json!({"key": key, "method": "bank_transfer", "amount_minor": amount, "reference": reference}))
        };
        let first = ok(&store, "boss", "POST", &uri, pay("a", 100_000, "GD1")).await;
        // Cùng khoá mà gõ lại số giao dịch khác: không phải một khoản mới.
        let expected = (409, "orders.payment_conflict");
        refused(&store, "boss", "POST", &uri, pay("a", 100_000, "GD-1"), expected).await;
        // Cùng số giao dịch, khoá khác: vẫn là khoản đó.
        assert_eq!(ok(&store, "boss", "POST", &uri, pay("b", 100_000, "GD1")).await["id"], first["id"]);
        assert_eq!(amounts(&store, &order).await, (100_000, 0, 38_000, 0));
        assert_eq!(store.seen(&order).await["payment_status"], "partially_paid");
        let expected = (409, "orders.payment_conflict");
        refused(&store, "boss", "POST", &uri, pay("a", 90_000, "GD1"), expected).await;
        let expected = (409, "orders.more_than_due");
        let answer = refused(&store, "boss", "POST", &uri, pay("c", 38_001, "GD2"), expected).await;
        assert!(text(&answer["detail"]).contains("38000"), "{answer}");
        for wrong in [0, -5] {
            let expected = (422, "validation_failed");
            refused(&store, "boss", "POST", &uri, pay("d", wrong, "GD3"), expected).await;
        }
        let bare = Some(json!({"key": "e", "method": "bank_transfer", "amount_minor": 38_000}));
        let answer = refused(&store, "boss", "POST", &uri, bare, (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["reference:required"]);
        ok(&store, "boss", "POST", &uri, pay("f", 38_000, "GD4")).await;
        assert_eq!(amounts(&store, &order).await, (138_000, 0, 0, 0));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Huỷ đơn đã trả tiền: nợ người mua đúng số đã trả, hoàn từng phần được, không bao giờ quá.
#[tokio::test]
async fn huy_don_da_tra_thi_phai_hoan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = store.buys("lan", &[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        store.pays(&order, 138_000).await;
        let uri = format!("/orders/{}/refunds", id(&order));
        let back = |key: &str, amount: i64| Some(json!({"key": key, "method": "bank_transfer", "amount_minor": amount, "reference": format!("H{key}")}));
        // Đơn còn hiệu lực thì không có gì để hoàn.
        let expected = (409, "orders.more_than_refundable");
        refused(&store, "boss", "POST", &uri, back("0", 1), expected).await;
        store.step(&order, "cancel").await;
        assert_eq!(amounts(&store, &order).await, (138_000, 0, 0, 138_000));
        let mine = ok(&store, "lan", "GET", &format!("/orders/me/{}", id(&order)), None).await;
        assert_eq!(mine["refund_by"], "2027-01-19T03:00:00Z", "30 ngày theo luật");
        let (_, waiting) = call(&store, "boss", "GET", "/orders?refund_waiting=true", None).await;
        assert_eq!(waiting["data"].as_array().unwrap().len(), 1);
        let first = ok(&store, "boss", "POST", &uri, back("1", 100_000)).await;
        assert_eq!(ok(&store, "boss", "POST", &uri, back("1", 100_000)).await["id"], first["id"]);
        refused(&store, "boss", "POST", &uri, back("2", 38_001), expected).await;
        ok(&store, "boss", "POST", &uri, back("3", 38_000)).await;
        assert_eq!(amounts(&store, &order).await, (138_000, 138_000, 0, 0));
        let seen = store.seen(&order).await;
        assert_eq!((&seen["payment_status"], &seen["refund_by"]), (&json!("refunded"), &Value::Null));
        // Tiền tới muộn cho đơn đã huỷ: có thật, nên ghi được và phải hoàn; nhưng không quá tổng đơn.
        let (late, _) = store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        store.step(&late, "cancel").await;
        store.pays(&late, 138_000).await;
        assert_eq!(amounts(&store, &late).await, (138_000, 0, 0, 138_000));
        assert_eq!(store.seen(&late).await["status"], "cancelled");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Giảm giá sau khi đã trả đủ: phần thừa thành tiền phải hoàn.
#[tokio::test]
async fn giam_gia_sau_khi_tra_du() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        store.pays(&order, 138_000).await;
        let less = json!({"discount": {"amount_minor": 8_000, "label": "Xin lỗi vì giao chậm"}, "shipping_fee_minor": 0});
        let uri = format!("/orders/{}/lower-price", id(&order));
        let after = ok(&store, "boss", "POST", &uri, Some(less)).await;
        assert_eq!((minor(&after, "total_minor"), minor(&after, "refund_due_minor")), (100_000, 38_000));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Không endpoint nào có chỗ cho số thẻ: thân request lạ bị từ chối, và tài liệu API không có trường nào như vậy.
#[tokio::test]
async fn khong_cho_nao_nhan_so_the() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let uri = format!("/orders/{}/payments", id(&order));
        let body = json!({"key": "a", "method": "cod", "amount_minor": 1, "card_number": "x"});
        let (status, _) = call(&store, "boss", "POST", &uri, Some(body)).await;
        assert!(status.is_client_error());
        let mut document = serde_json::to_value(store.openapi()).unwrap();
        // Chỉ các endpoint và kiểu của module này.
        document["paths"].as_object_mut().unwrap().retain(|path, _| path.contains("/orders"));
        let own = serde_json::to_string(&document["paths"]).unwrap();
        let schemas = document["components"]["schemas"].as_object_mut().unwrap();
        schemas.retain(|name, _| own.contains(&format!("/{name}\"")));
        assert!(schemas.len() > 20);
        fn names(value: &Value, found: &mut Vec<String>) {
            if let Some(fields) = value["properties"].as_object() {
                found.extend(fields.keys().cloned());
            }
            match value {
                Value::Object(all) => all.values().for_each(|one| names(one, found)),
                Value::Array(all) => all.iter().for_each(|one| names(one, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        names(&document, &mut found);
        let bad = |name: &&String| {
            ["card", "cvv", "cvc", "expiry"].iter().any(|word| name.contains(word))
        };
        assert_eq!(found.iter().filter(bad).collect::<Vec<_>>(), Vec::<&String>::new());
    })
    .await
    .unwrap();
}
