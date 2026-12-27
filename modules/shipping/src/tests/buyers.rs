//! Người mua và khách vãng lai tra hành trình: chỉ đơn của mình, không ghi chú, không điều đang vướng; trang chính sách giao hàng công khai.

use autoxide_kernel::access::Principal;

use super::*;

/// Giỏ của `who` (rỗng: khách vãng lai) với một `variant`, đặt giao qua `service`. Trả (đơn, mã mở đơn).
async fn buys(store: &Store, who: &str, variant: &str, service: &str) -> (Value, String) {
    let body = json!({"variant_id": variant, "quantity": 1});
    let cart = ok(store, who, "POST", "/orders/cart/lines", Some(body)).await;
    let address = json!({"province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"});
    let ask = json!({"cart_key": cart["cart_key"], "address": address, "shipping_method": chosen(service)});
    let quote = ok(store, who, "POST", "/orders/checkout/quote", Some(ask)).await;
    let body = json!({"checkout_key": Uuid::now_v7(), "cart_key": cart["cart_key"], "expected_total_minor": quote["total_minor"], "name": "Ada Example",
        "email": "ada@example.com", "phone": "0912 345 678", "address": address, "shipping_method": chosen(service), "payment_method": "cod"});
    let placed = ok(store, who, "POST", "/orders/checkout", Some(body)).await;
    let order = placed["order"].clone();
    ok(store, "boss", "POST", &format!("/orders/{}/confirm", id(&order)), None).await;
    (order, placed["access_key"].as_str().unwrap_or_default().to_owned())
}

#[tokio::test]
async fn nguoi_mua_xem_hanh_trinh() {
    TestDatabase::run(async |test| {
        let key = Principal::new(Uuid::from_u128(LAN), Vec::<String>::new());
        let app = people(builder(test)).principal("lan-key", key.via_api_key(Uuid::from_u128(0xc4ed)));
        let store = stock_up(app.build().await.unwrap()).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, _) = buys(&store, "lan", &pan, &store.fake).await;
        let uri = format!("/shipping/me/orders/{}", id(&order));
        let seen = ok(&store, "lan", "GET", &uri, None).await;
        assert_eq!((&seen["order_number"], &seen["parcels"]), (&order["number"], &json!([])));
        let parcel = store.pack(&order).await;
        ok(&store, "boss", "PATCH", &format!("/shipping/parcels/{}", id(&parcel)), Some(json!({"note": "GHICHUNOIBO"}))).await;
        store.app.clock().set(at("2026-12-20T12:00:00Z"));
        let code = &parcel["tracking_code"];
        // Tin tới ngược thứ tự: người mua vẫn thấy đúng thứ tự thời gian.
        for (id, status, when) in [("2", "in_transit", "07"), ("1", "picked_up", "05"), ("3", "failed", "09")] {
            let news = json!([{"id": id, "code": code, "status": status, "at": format!("2026-12-20T{when}:00:00Z"), "reason": "cannot_contact", "place": "Bưu cục Ví Dụ"}]);
            store.tells(news).await;
        }
        let seen = ok(&store, "lan", "GET", &uri, None).await;
        let mine = &seen["parcels"][0];
        assert_eq!((&mine["status"], &mine["reason"]), (&json!("failed"), &json!("cannot_contact")));
        assert_eq!((&mine["carrier_name"], &mine["tracking_code"], &mine["cash_minor"]), (&json!("Hãng Giả"), code, &json!(125_000)));
        assert_eq!((&mine["expected_from"], &mine["expected_to"]), (&json!("2026-12-21"), &json!("2026-12-23")));
        let steps: Vec<&str> = mine["steps"].as_array().unwrap().iter().map(|one| one["status"].as_str().unwrap()).collect();
        assert_eq!(steps, ["waiting", "picked_up", "in_transit", "failed"]);
        let all = seen.to_string();
        assert!(!all.contains("GHICHUNOIBO") && !all.contains("problem") && !all.contains("b055"), "{all}");
        // Người khác, khoá API của chính người đó, người không đăng nhập.
        refused(&store, "minh", "GET", &uri, None, (404, "shipping.order_not_found")).await;
        refused(&store, "lan-key", "GET", &uri, None, (403, "shipping.own_session_required")).await;
        let (status, _) = call(&store, "", "GET", &uri, None).await;
        assert_eq!(status.as_u16(), 401);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_vang_lai_xem_hanh_trinh() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, key) = buys(&store, "", &pan, &store.own).await;
        let (other, other_key) = buys(&store, "", &pan, &store.own).await;
        let (hers, _) = buys(&store, "lan", &pan, &store.own).await;
        store.pack(&order).await;
        let view = "/shipping/guest/view";
        let named = |number: &Value, key: &str| Some(json!({"number": number, "access_key": key}));
        let seen = ok(&store, "", "POST", view, named(&order["number"], &key)).await;
        assert_eq!(seen["parcels"][0]["status"], "waiting");
        let mut answers = Vec::new();
        for body in [
            named(&order["number"], &other_key),
            named(&other["number"], &key),
            named(&order["number"], ""),
            named(&json!("DH000000-9999"), &key),
            named(&hers["number"], &key),
        ] {
            let answer =
                refused(&store, "", "POST", view, body, (404, "shipping.order_not_found")).await;
            answers.push((answer["title"].clone(), answer["detail"].clone()));
        }
        assert!(
            answers.iter().all(|one| *one == answers[0]),
            "mọi cách sai trả lời như nhau: {answers:?}"
        );
        // Dò liên tục thì bị chặn.
        for _ in 0..200 {
            let (status, answer) =
                call(&store, "", "POST", view, named(&order["number"], "sai")).await;
            if status.as_u16() == 429 {
                assert_eq!(answer["code"], "shipping.too_many_requests");
                return;
            }
        }
        panic!("nobody was stopped");
    })
    .await
    .unwrap();
}

/// Trang chính sách giao hàng: ai giao, vùng nào, bao nhiêu tiền, mấy ngày, được kiểm hàng không. Cách đang tắt hay chưa có phí thì không khoe.
#[tokio::test]
async fn trang_chinh_sach() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let zone = json!({"org_id": root(&store).as_uuid(), "zone": {"name": "Nội thành", "areas": [{"province_code": "01"}]}});
        let zone = id(&ok(&store, "boss", "POST", "/shipping/zones", Some(zone)).await);
        store.app.clock().advance(Duration::from_mins(1));
        let rates = json!({"rates": [{"zone_id": zone, "fee_minor": 20_000, "min_days": 1, "max_days": 1, "free_from_minor": 500_000}, {"fee_minor": 40_000, "min_days": 2, "max_days": 5}]});
        ok(&store, "boss", "POST", &format!("/shipping/services/{}/tariffs", store.own), Some(rates)).await;
        ok(&store, "boss", "POST", "/shipping/services", Some(service_body(root(&store).as_uuid(), "Chưa có phí", "own"))).await;
        let answer = store.get("/api/v1/shipping/public/services").send().await.unwrap();
        assert!(answer.header("cache-control").contains("max-age"), "{}", answer.header("cache-control"));
        let page = answer.json();
        let names: Vec<&str> = page["data"].as_array().unwrap().iter().map(|one| one["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Giao tiêu chuẩn", "Nhận tại cửa hàng", "Giao qua hãng"]);
        let first = &page["data"][0];
        assert_eq!((&first["inspection"], &first["carrier"], &first["rates"][0]["zone"]), (&json!("look"), &Value::Null, &json!("Nội thành")));
        assert_eq!((minor(&first["rates"][0], "free_from_minor"), minor(&first["rates"][1], "fee_minor")), (500_000, 40_000));
        assert_eq!(page["data"][2]["carrier"], "Hãng Giả");
        assert_eq!(first["zones"], json!([{"id": zone, "name": "Nội thành", "areas": [{"province_code": "01", "province_name": "Thanh pho Ha Noi", "commune_code": null, "commune_name": null}]}]));
        let (_, one) = call(&store, "", "GET", "/shipping/public/services?limit=2", None).await;
        let cursor = text(&one["pagination"]["next_cursor"]);
        let (_, two) = call(&store, "", "GET", &format!("/shipping/public/services?limit=2&cursor={cursor}"), None).await;
        assert_eq!(two["data"][0]["name"], "Giao qua hãng");
        let off = Some(json!({"active": false}));
        let uri = format!("/shipping/services/{}/units/{}", store.own, root(&store).as_uuid());
        ok(&store, "boss", "PUT", &uri, off).await;
        let (_, page) = call(&store, "", "GET", "/shipping/public/services", None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 2);
        refused(&store, "", "GET", "/shipping/public/services?site=khong-co", None, (404, "shipping.site_not_found")).await;
    })
    .await
    .unwrap();
}
