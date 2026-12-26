//! Nhân viên: nhập đơn hộ, giảm giá và phí tay có quyền riêng, sửa người nhận, lọc danh sách.

use super::*;

fn entered(store: &Store, key: &str, variant: &str) -> Value {
    json!({
        "key": key,
        "org_id": root(store).as_uuid(),
        "name": "Bob Example",
        "phone": "0912 000 333",
        "lines": [{"variant_id": variant, "quantity": 2}],
        "address": {"province_code": "01", "commune_code": "00004", "line": "5 Hang Bai"},
        "shipping_method": store.delivery,
        "payment_method": "cod",
    })
}

#[tokio::test]
async fn nhap_don_ho() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let body = entered(&store, "a", &pan);
        let made = ok(&store, "clerk", "POST", "/orders", Some(body.clone())).await;
        assert_eq!((minor(&made, "total_minor"), &made["status"]), (246_000, &json!("pending")));
        // Trả lời không mang dữ liệu cá nhân; gửi lại cùng khoá là đơn cũ.
        assert!(!made.to_string().contains("Example"));
        assert_eq!(ok(&store, "clerk", "POST", "/orders", Some(body.clone())).await["id"], made["id"]);
        let seen = store.seen(&made).await;
        assert_eq!((&seen["channel"], &seen["user_id"]), (&json!("staff"), &Value::Null));
        // Giá không đặt được bằng bất kỳ trường nào.
        let mut cheap = entered(&store, "b", &pan);
        cheap["lines"][0]["unit_price_minor"] = json!(1);
        let (status, _) = call(&store, "clerk", "POST", "/orders", Some(cheap)).await;
        assert!(status.is_client_error());
        // Giảm giá, phí tay: cần quyền riêng.
        for change in [json!({"discount": {"amount_minor": 1, "label": "x"}}), json!({"shipping_fee_minor": 0})] {
            let mut body = entered(&store, "c", &pan);
            merge(&mut body, change);
            let (status, answer) = call(&store, "clerk", "POST", "/orders", Some(body)).await;
            assert_eq!(status.as_u16(), 403, "{answer}");
        }
        let mut body = entered(&store, "d", &pan);
        merge(&mut body, json!({"discount": {"percent": "7.5", "label": "Quen"}, "shipping_fee_minor": 12_000, "shipping_method": null}));
        let made = ok(&store, "boss", "POST", "/orders", Some(body)).await;
        // 216.000 − 16.200 + 12.000.
        assert_eq!(minor(&made, "total_minor"), 211_800);
        for (discount, field) in [
            (json!({"percent": "100.5", "label": "x"}), "discount:invalid"),
            (json!({"percent": "-5", "label": "x"}), "discount:invalid"),
            (json!({"percent": "1/3", "label": "x"}), "discount:invalid"),
            (json!({"amount_minor": -5, "label": "x"}), "discount:invalid"),
            (json!({"amount_minor": 5, "percent": "5", "label": "x"}), "discount:invalid"),
            (json!({"amount_minor": 5, "label": " "}), "discount.label:length"),
        ] {
            let mut body = entered(&store, "e", &pan);
            body["discount"] = discount;
            let answer = refused(&store, "boss", "POST", "/orders", Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [field]);
        }
        let mut twice = entered(&store, "f", &pan);
        twice["lines"] = json!([{"variant_id": pan, "quantity": 1}, {"variant_id": pan, "quantity": 0}]);
        let answer = refused(&store, "boss", "POST", "/orders", Some(twice), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["lines.1.quantity:range", "lines.1.variant_id:duplicate"]);
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Tổng chỉ giảm được, không tăng; thuế tính lại; cần `If-Match`; hàng đã đi thì thôi.
#[tokio::test]
async fn giam_tien_va_sua_nguoi_nhan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 2)], json!({})).await;
        let uri = format!("/orders/{}", id(&order));
        let lower = format!("{uri}/lower-price");
        let more = json!({"shipping_fee_minor": 30_001});
        let answer = refused(&store, "boss", "POST", &lower, Some(more), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["shipping_fee_minor:range"]);
        let less = json!({"discount": {"percent": "10", "label": "Quen"}});
        let version = text(&store.seen(&order).await["version"]);
        let (status, first) = call_at(&store, "boss", "POST", &lower, &version, Some(less.clone())).await;
        assert_eq!((status.as_u16(), minor(&first["data"], "total_minor")), (200, 224_400));
        let (status, _) = call_at(&store, "boss", "POST", &lower, &version, Some(less)).await;
        assert_eq!(status.as_u16(), 412);
        // Giảm hơn cả tiền hàng: hàng về 0, phí giao còn.
        let all = json!({"discount": {"amount_minor": 900_000, "label": "Tặng"}});
        let after = ok(&store, "boss", "POST", &lower, Some(all)).await;
        assert_eq!(minor(&after, "total_minor"), 30_000);
        let (status, _) = call(&store, "clerk", "POST", &lower, Some(json!({"shipping_fee_minor": 0}))).await;
        assert_eq!(status.as_u16(), 403);

        let to = |province: &str, commune: &str| json!({"address": {"recipient_name": "Eve Example", "recipient_phone": "0912000444", "province_code": province, "commune_code": commune, "line": "9 Hang Gai"}, "staff_note": "Gọi trước"});
        refused(&store, "clerk", "PATCH", &uri, Some(to("79", "26734")), (409, "orders.other_province")).await;
        ok(&store, "clerk", "PATCH", &uri, Some(to("01", "00004"))).await;
        let seen = store.seen(&order).await;
        assert_eq!((&seen["address"]["line"], &seen["staff_note"]), (&json!("9 Hang Gai"), &json!("Gọi trước")));
        // Không gửi `If-Match`: 428.
        let request = store.patch(&format!("/api/v1{uri}")).token("clerk").json(json!({"staff_note": "x"}));
        assert_eq!(request.send().await.unwrap().status_code().as_u16(), 428);
        store.steps(&order, &["confirm", "ship"]).await;
        refused(&store, "clerk", "PATCH", &uri, Some(to("01", "00004")), (409, "orders.wrong_status")).await;
        ok(&store, "clerk", "PATCH", &uri, Some(json!({"staff_note": ""}))).await;
        assert_eq!(store.seen(&order).await["staff_note"], Value::Null);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Lọc và phân trang của danh sách.
#[tokio::test]
async fn loc_danh_sach() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 50).await;
        let mut made = Vec::new();
        for _ in 0..5 {
            made.push(store.guest_buys(&[(&pan, 1)], json!({})).await.0);
        }
        store.step(&made[1], "confirm").await;
        store.step(&made[2], "cancel").await;
        store.pays(&made[3], 138_000).await;
        let ids = async |query: &str| {
            let (status, page) =
                call(&store, "clerk", "GET", &format!("/orders?{query}"), None).await;
            assert!(status.is_success(), "{page}");
            page["data"].as_array().unwrap().iter().map(id).collect::<Vec<_>>()
        };
        let of = |at: &[usize]| at.iter().map(|at| id(&made[*at])).collect::<Vec<_>>();
        assert_eq!(ids("").await, of(&[4, 3, 2, 1, 0]));
        assert_eq!(ids("status=pending").await, of(&[4, 3, 0]));
        assert_eq!(ids("payment_status=paid").await, of(&[3]));
        assert_eq!(ids("delivery_status=waiting&status=confirmed").await, of(&[1]));
        assert_eq!(ids("number=dh261220-0003").await, of(&[2]));
        assert_eq!(ids(&format!("org_id={}", Uuid::now_v7())).await, Vec::<String>::new());
        let (_, first) = call(&store, "clerk", "GET", "/orders?limit=2", None).await;
        let cursor = text(&first["pagination"]["next_cursor"]);
        assert_eq!(ids(&format!("limit=2&cursor={cursor}")).await, of(&[2, 1]));
        for wrong in ["status=placing", "payment_status=x", "limit=0"] {
            let (status, _) = call(&store, "clerk", "GET", &format!("/orders?{wrong}"), None).await;
            assert_eq!(status.as_u16(), 422, "{wrong}");
        }
    })
    .await
    .unwrap();
}

/// Lọc theo ngày đặt, với đồng hồ thật (ID sinh theo giờ thật).
#[tokio::test]
async fn loc_theo_ngay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 50).await;
        store.clock().set(Timestamp::from_unix_millis(uuid_millis()).unwrap());
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let now = store.clock().now();
        let hour = Duration::from_hours(1);
        for (from, to, count) in [
            (now - hour, now + hour, 1),
            (now, now + hour, 1),
            (now + hour, now + hour + hour, 0),
            (now - hour - hour, now - hour, 0),
        ] {
            let uri = format!("/orders?from={}&to={}", from.to_rfc3339(), to.to_rfc3339());
            let uri = uri.replace('+', "%2B");
            let (status, page) = call(&store, "clerk", "GET", &uri, None).await;
            assert!(status.is_success(), "{page}");
            assert_eq!(page["data"].as_array().unwrap().len(), count, "{uri} {order}");
        }
    })
    .await
    .unwrap();
}

/// Giờ thật, đọc từ một UUIDv7 vừa sinh: đồng hồ của test không đổi được nó.
fn uuid_millis() -> i64 {
    i64::try_from(Uuid::now_v7().as_u128() >> 80).unwrap()
}
