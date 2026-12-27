//! Đặt hàng: đúng một lần cho mỗi khoá, đúng số tiền đã thấy, và đơn là bản chép không đổi theo `catalog`, `customers`.

use super::*;

#[tokio::test]
async fn khach_vang_lai_dat_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (pan, cup) =
            (store.goods("CHAO", 108_000, 5).await, store.goods("COC", 54_000, 5).await);
        let cart = store.guest_cart(&[(&pan, 2), (&cup, 1)]).await;
        let change = json!({"note": "Gọi trước khi giao"});
        let placed = store.checks_out("", Some(&cart), change).await;
        let order = &placed["order"];
        assert_eq!(order["number"], "DH261220-0001");
        assert_eq!(
            (&order["status"], &order["payment_status"]),
            (&json!("pending"), &json!("unpaid"))
        );
        let amounts = &order["amounts"];
        assert_eq!(minor(amounts, "total_minor"), 300_000);
        assert_eq!(
            (minor(amounts, "goods_minor"), minor(amounts, "shipping_minor")),
            (270_000, 30_000)
        );
        // 300.000 đã gồm 8%: 22.222; chưa phải số chốt.
        assert_eq!((minor(amounts, "tax_minor"), &amounts["tax_final"]), (22_222, &json!(false)));
        assert_eq!(
            amounts["tax_rates"],
            json!([{"rate": "8%", "net_minor": 277_778, "tax_minor": 22_222}])
        );
        assert_eq!(minor(amounts, "due_minor"), 300_000);
        assert_eq!(order["address"]["commune_name"], "Phuong Ba Dinh");
        assert_eq!(order["address"]["recipient_phone"], "+84912345678");
        assert_eq!((&order["can_cancel"], &order["return_windows"]), (&json!(true), &json!([])));
        // Hàng được giữ, giỏ trống.
        assert_eq!(store.stock_of(&pan).await, (5, 2, 3));
        let empty =
            ok(&store, "", "POST", "/orders/cart/view", Some(json!({"cart_key": cart}))).await;
        assert_eq!(empty["lines"], json!([]));
        // Mở lại bằng số đơn và mã; người mua không thấy thứ nội bộ.
        let key = json!({"number": " dh261220-0001 ", "access_key": placed["access_key"]});
        let again = ok(&store, "", "POST", "/orders/guest/view", Some(key)).await;
        assert_eq!(&again, order);
        for hidden in
            ["customer_id", "user_id", "staff_note", "stock", "org_id", "version", "channel"]
        {
            assert!(order.get(hidden).is_none(), "{hidden}");
        }
        let seen = store.seen(order).await;
        assert_eq!((&seen["stock"], &seen["customer_id"]), (&json!("held"), &Value::Null));
        assert_eq!(seen["note"], "Gọi trước khi giao");
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Mất câu trả lời thì gửi lại: cùng đơn, cùng mã, không giữ thêm hàng. Cùng khoá mà lệnh khác là lỗi; khoá của người này không đụng khoá của người kia.
#[tokio::test]
async fn gui_lai_cung_khoa() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let cart = store.guest_cart(&[(&pan, 2)]).await;
        let mut order = store.order("khoa-1", 246_000);
        order["cart_key"] = json!(cart);
        let first = ok(&store, "", "POST", "/orders/checkout", Some(order.clone())).await;
        let second = ok(&store, "", "POST", "/orders/checkout", Some(order.clone())).await;
        assert_eq!(first, second);
        assert_eq!(store.stock_of(&pan).await, (9, 2, 7));
        let mut other = order.clone();
        other["note"] = json!("khác");
        let expected = (409, "orders.checkout_key_reused");
        refused(&store, "", "POST", "/orders/checkout", Some(other), expected).await;
        // Khoá mới mà giỏ trống.
        let mut empty = order.clone();
        empty["checkout_key"] = json!("khoa-2");
        let expected = (409, "orders.cart_empty");
        refused(&store, "", "POST", "/orders/checkout", Some(empty), expected).await;
        let other = store.guest_cart(&[(&pan, 2)]).await;
        order["cart_key"] = json!(other);
        let third = ok(&store, "", "POST", "/orders/checkout", Some(order)).await;
        assert_ne!(third["order"]["id"], first["order"]["id"]);
        assert_eq!(third["order"]["number"], "DH261220-0002");
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Tổng đã đổi từ lúc người mua xem thì không đặt gì; client không đặt được giá, kể cả qua tổng mong đợi.
#[tokio::test]
async fn tong_phai_la_so_da_thay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let mut order = store.order("k", 138_000);
        order["cart_key"] = json!(cart);
        let raise = json!({"items": [{"variant_id": pan, "amount_minor": 118_000}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(raise)).await;
        for asked in [138_000, 1, 0, -148_000] {
            order["expected_total_minor"] = json!(asked);
            let expected = (409, "orders.total_changed");
            let body = Some(order.clone());
            let answer = refused(&store, "", "POST", "/orders/checkout", body, expected).await;
            assert!(text(&answer["detail"]).contains("148000"), "{answer}");
        }
        assert_eq!((audit(&store).await, store.stock_of(&pan).await), (0, (9, 0, 9)));
        order["expected_total_minor"] = json!(148_000);
        ok(&store, "", "POST", "/orders/checkout", Some(order)).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đơn không đổi khi hàng đổi tên, đổi giá, ngừng bán, và khi khách sửa hồ sơ, xoá địa chỉ.
#[tokio::test]
async fn don_la_ban_chep() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let profile = json!({"name": "Lan Example", "email": "lan@example.com", "phone": "0912345678"});
        ok(&store, "lan", "PATCH", "/customers/me", Some(profile)).await;
        let address = json!({"recipient_name": "Lan Example", "recipient_phone": "0912000111", "province_code": "79", "commune_code": "26734", "line": "1 Le Loi"});
        let saved = ok(&store, "lan", "POST", "/customers/me/addresses", Some(address)).await;
        // Không gửi tên, liên hệ: lấy của hồ sơ.
        let change = json!({"name": null, "email": null, "phone": null, "address": {"saved_id": saved["id"]}});
        let order = store.buys("lan", &[(&pan, 1)], change).await;
        assert_eq!(order["buyer"], json!({"name": "Lan Example", "email": "lan@example.com", "phone": "+84912345678"}));
        assert_eq!(order["address"]["line"], "1 Le Loi");
        let before = store.seen(&order).await;
        assert_eq!((&before["user_id"], before["customer_id"].is_string()), (&json!(Uuid::from_u128(LAN)), true));

        let product = text(&before["lines"][0]["product_id"]);
        let rename = json!({"translations": [{"locale": "vi", "name": "Tên khác hẳn"}], "tax_category": "vat.standard"});
        ok(&store, "boss", "PATCH", &format!("/catalog/products/{product}"), Some(rename)).await;
        let raise = json!({"items": [{"variant_id": pan, "amount_minor": 999_000}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(raise)).await;
        let new = json!({"name": "Ten Moi", "phone": "0988888888"});
        ok(&store, "lan", "PATCH", "/customers/me", Some(new)).await;
        let uri = format!("/customers/me/addresses/{}", id(&saved));
        ok(&store, "lan", "DELETE", &uri, None).await;
        assert_eq!(store.seen(&order).await, before);
        // Địa chỉ của người khác không dùng được, và không nói là của ai.
        ok(&store, "minh", "PATCH", "/customers/me", Some(json!({"name": "Minh Example", "email": "minh@example.com"}))).await;
        let theirs = json!({"recipient_name": "Minh", "recipient_phone": "0912000222", "province_code": "01", "commune_code": "00004", "line": "2 Pho Hue"});
        let theirs = ok(&store, "minh", "POST", "/customers/me/addresses", Some(theirs)).await;
        ok(&store, "lan", "POST", "/orders/cart/lines", Some(json!({"variant_id": pan, "quantity": 1}))).await;
        let mut body = store.order("lay-dia-chi", 0);
        body["address"] = json!({"saved_id": theirs["id"]});
        let expected = (422, "validation_failed");
        let answer = refused(&store, "lan", "POST", "/orders/checkout", Some(body), expected).await;
        assert_eq!(problems(&answer), ["address.saved_id:not_found"]);
        audit(&store).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thieu_gi_thi_noi_het_mot_lan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let asks = async |change: Value| {
            let mut order = store.order("k", 138_000);
            order["cart_key"] = json!(cart);
            merge(&mut order, change);
            let (status, answer) = call(&store, "", "POST", "/orders/checkout", Some(order)).await;
            assert_eq!(status.as_u16(), 422, "{answer}");
            problems(&answer)
        };
        let none = json!({"name": null, "email": null, "phone": null, "address": null, "shipping_method": null});
        assert_eq!(asks(none).await, ["name:required", "phone:required", "shipping_method:required"]);
        assert_eq!(asks(json!({"address": null})).await, ["address:required"]);
        assert_eq!(asks(json!({"phone": null})).await, ["phone:required"]);
        let old = json!({"address": {"province_code": "01", "commune_code": "00001", "line": "1"}});
        assert_eq!(asks(old).await, ["address.commune_code:address.unit_expired"]);
        assert_eq!(asks(json!({"payment_method": "the-tin-dung"})).await, ["payment_method:not_offered"]);
        assert_eq!(asks(json!({"shipping_method": "la-la"})).await, ["shipping_method:not_offered"]);
        assert_eq!(asks(json!({"checkout_key": "có dấu"})).await, ["checkout_key:format"]);
        // Nhận tại cửa hàng thì không cần địa chỉ, không có phí.
        let mut order = store.order("k", 108_000);
        merge(&mut order, json!({"cart_key": cart, "address": null, "shipping_method": store.pickup}));
        let placed = ok(&store, "", "POST", "/orders/checkout", Some(order)).await;
        assert_eq!((&placed["order"]["address"], &placed["order"]["pickup"]), (&Value::Null, &json!(true)));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Khách bị chặn không đặt được, không biết vì sao. Hàng giới hạn tuổi phải xác nhận, và đơn ghi lại lời xác nhận.
#[tokio::test]
async fn khach_bi_chan_va_tuoi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let rule = json!({"kind": "min_age", "years": 18, "reason": "Quy định", "effective_from": "2020-01-01"});
        ok(&store, "boss", "POST", "/catalog/rules", Some(rule)).await;
        drain(&store).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let quote = json!({"cart_key": cart});
        let quote = ok(&store, "", "POST", "/orders/checkout/quote", Some(quote)).await;
        // Tuổi không kéo theo cách trả tiền: chỉ hàng có quy tắc "không tiền mặt" (rượu, bia) mới bỏ `cod`.
        assert_eq!((&quote["min_age"], &quote["payment_methods"]), (&json!(18), &json!(["cod", "bank_transfer"])));
        let rule = json!({"kind": "no_cash", "reason": "Rượu, bia", "effective_from": "2020-01-01"});
        ok(&store, "boss", "POST", "/catalog/rules", Some(rule)).await;
        drain(&store).await;
        let quote = ok(&store, "", "POST", "/orders/checkout/quote", Some(json!({"cart_key": cart}))).await;
        assert_eq!((&quote["min_age"], &quote["payment_methods"]), (&json!(18), &json!(["bank_transfer"])));
        let mut order = store.order("k", 138_000);
        order["cart_key"] = json!(cart);
        let invalid = (422, "validation_failed");
        let answer = refused(&store, "", "POST", "/orders/checkout", Some(order.clone()), invalid).await;
        assert_eq!(problems(&answer), ["payment_method:not_offered"]);
        order["payment_method"] = json!("bank_transfer");
        let expected = (409, "orders.age_not_confirmed");
        refused(&store, "", "POST", "/orders/checkout", Some(order.clone()), expected).await;
        order["confirm_age"] = json!(true);
        let placed = ok(&store, "", "POST", "/orders/checkout", Some(order)).await;
        assert_eq!(store.seen(&placed["order"]).await["confirmed_age"], json!(18));

        let profile = json!({"name": "Lan Example", "email": "lan@example.com"});
        let me = ok(&store, "lan", "PATCH", "/customers/me", Some(profile)).await;
        let block = Some(json!({"status": "blocked"}));
        ok(&store, "boss", "PATCH", &format!("/customers/{}", id(&me)), block).await;
        ok(&store, "lan", "POST", "/orders/cart/lines", Some(json!({"variant_id": pan, "quantity": 1}))).await;
        let mut order = store.order("k", 138_000);
        merge(&mut order, json!({"confirm_age": true, "payment_method": "bank_transfer"}));
        let expected = (403, "orders.not_accepted");
        refused(&store, "lan", "POST", "/orders/checkout", Some(order), expected).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Rượu, bia bán trên mạng: người tự đến nhận vẫn khai nơi ở, tiền mặt không ghi được kể cả nhân viên; bán tại cửa hàng thì được.
#[tokio::test]
async fn ruou_bia_tu_den_nhan() {
    TestDatabase::run(async |test| {
        // Máy chủ website nhập đơn hộ người mua bằng API key của một người có quyền nhập đơn.
        let key = autoxide_kernel::access::Principal::new(Uuid::from_u128(0xc1), ["orders.write".to_owned(), "catalog.read".to_owned()])
            .via_api_key(Uuid::from_u128(77));
        let store = stock_up(people(builder(test)).principal("shop-key", key).build().await.unwrap()).await;
        let (beer, pan) = (store.goods("BIA", 108_000, 99).await, store.goods("CHAO", 108_000, 99).await);
        // Đơn đặt TRƯỚC khi có quy tắc: vẫn nhận tiền mặt như lúc đặt.
        let (before, _) = store.guest_buys(&[(&beer, 1)], json!({"payment_method": "bank_transfer"})).await;
        let all = ok(&store, "boss", "GET", "/catalog/products", None).await;
        let of = all.as_array().unwrap().iter().find(|one| one.to_string().contains("Hàng BIA"));
        let shelf = json!({"translations": [{"locale": "vi", "name": "Bia"}]});
        let shelf = id(&ok(&store, "boss", "POST", "/catalog/categories", Some(shelf)).await);
        let product = format!("/catalog/products/{}", id(of.unwrap()));
        ok(&store, "boss", "PATCH", &product, Some(json!({"category_ids": [shelf]}))).await;
        for kind in ["age_declaration", "no_cash"] {
            let rule = json!({"kind": kind, "reason": "Rượu, bia", "category_id": shelf, "effective_from": "2020-01-01"});
            ok(&store, "boss", "POST", "/catalog/rules", Some(rule)).await;
        }
        drain(&store).await;
        let pickup = json!({"shipping_method": store.pickup, "payment_method": "bank_transfer"});

        let cart = store.guest_cart(&[(&beer, 1), (&pan, 1)]).await;
        let quote = json!({"cart_key": cart, "shipping_method": store.pickup});
        let quote = ok(&store, "", "POST", "/orders/checkout/quote", Some(quote)).await;
        assert_eq!((&quote["address_required"], &quote["payment_methods"]), (&json!(true), &json!(["bank_transfer"])));
        let mut order = store.order("k", 216_000);
        merge(&mut order, pickup.clone());
        merge(&mut order, json!({"cart_key": cart, "address": null, "phone": null}));
        let invalid = (422, "validation_failed");
        let answer = refused(&store, "", "POST", "/orders/checkout", Some(order.clone()), invalid).await;
        assert_eq!(problems(&answer), ["address:required"]);
        // Không ai giao hàng nên số điện thoại không bắt buộc.
        merge(&mut order, json!({"address": {"province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"}}));
        let placed = ok(&store, "", "POST", "/orders/checkout", Some(order)).await["order"].clone();
        // Nhân viên sửa nơi ở được dù khách không cho số điện thoại.
        let to = json!({"address": {"recipient_name": "Ada Example", "province_code": "01", "commune_code": "00004", "line": "14 Trang Tien"}});
        let (status, answer) = call_at(&store, "boss", "PATCH", &format!("/orders/{}", id(&placed)), "*", Some(to)).await;
        assert!(status.is_success(), "{answer}");
        let seen = store.seen(&placed).await;
        assert_eq!((&seen["pickup"], &seen["address"]["line"]), (&json!(true), &json!("14 Trang Tien")), "{seen}");
        assert_eq!((&seen["amounts"]["shipping_minor"], &seen["no_cash"]), (&json!(0), &json!(true)));

        let pay = |method: &str| Some(json!({"key": method, "method": method, "amount_minor": 1_000, "reference": "FT1"}));
        let uri = |order: &Value| format!("/orders/{}/payments", id(order));
        let expected = (409, "orders.cash_not_allowed");
        refused(&store, "boss", "POST", &uri(&placed), pay("cod"), expected).await;
        ok(&store, "boss", "POST", &uri(&placed), pay("bank_transfer")).await;
        ok(&store, "boss", "POST", &uri(&before), pay("cod")).await;

        // Hàng khác: địa chỉ gửi kèm khi tự đến nhận bị bỏ, như trước.
        let (plain, _) = store.guest_buys(&[(&pan, 1)], pickup.clone()).await;
        let plain = store.seen(&plain).await;
        assert_eq!((&plain["address"], &plain["no_cash"]), (&Value::Null, &json!(false)));

        // Nhân viên: bán tại cửa hàng thì nhận tiền mặt và không hỏi địa chỉ; nhập đơn để giao thì không nhận.
        let mut counter = json!({"key": "a", "org_id": root(&store).as_uuid(), "name": "Bob Example", "phone": "0912 000 333",
            "lines": [{"variant_id": beer, "quantity": 1}], "shipping_method": store.pickup, "payment_method": "cod"});
        let mut by_key = counter.clone();
        by_key["key"] = json!("may");
        let answer = refused(&store, "shop-key", "POST", "/orders", Some(by_key), invalid).await;
        assert_eq!(problems(&answer), ["address:required", "payment_method:not_offered"]);
        let sold = ok(&store, "clerk", "POST", "/orders", Some(counter.clone())).await;
        // Không gửi đi qua bên giao hàng được: đó là bán từ xa.
        store.step(&sold, "confirm").await;
        let ship = format!("/orders/{}/ship", id(&sold));
        for body in [json!({"carrier": "Xe Nhanh"}), json!({"tracking_code": "XN1"})] {
            refused(&store, "boss", "POST", &ship, Some(body), (409, "orders.nothing_to_deliver")).await;
        }
        assert_eq!(store.seen(&sold).await["no_cash"], false);
        ok(&store, "boss", "POST", &uri(&sold), pay("cod")).await;
        merge(&mut counter, json!({"key": "b", "shipping_method": store.delivery,
            "address": {"province_code": "01", "commune_code": "00004", "line": "5 Hang Bai"}}));
        let answer = refused(&store, "clerk", "POST", "/orders", Some(counter.clone()), invalid).await;
        assert_eq!(problems(&answer), ["payment_method:not_offered"]);
        counter["payment_method"] = json!("bank_transfer");
        let sent = ok(&store, "clerk", "POST", "/orders", Some(counter)).await;
        refused(&store, "boss", "POST", &uri(&sent), pay("cod"), expected).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Phí giao: theo tỉnh, miễn phí từ một mức (tính sau giảm giá), và website không giao tới thì nói ngay.
#[tokio::test]
async fn phi_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 99).await;
        let method = json!({"method": {"name": "Nội thành", "fee_minor": 15_000, "free_from_minor": 216_000, "province_codes": ["01"], "position": 1}, "org_id": root(&store).as_uuid()});
        ok(&store, "boss", "POST", "/orders/shipping-methods", Some(method)).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let quote = async |province: Option<&str>| {
            let address = province.map(|code| json!({"province_code": code}));
            let body = json!({"cart_key": cart, "address": address});
            let quote = ok(&store, "", "POST", "/orders/checkout/quote", Some(body)).await;
            let methods = quote["shipping_methods"].as_array().unwrap().iter();
            methods.map(|one| (text(&one["name"]), minor(one, "fee_minor"))).collect::<Vec<_>>()
        };
        let far = [("Giao tiêu chuẩn".to_owned(), 30_000), ("Nhận tại cửa hàng".to_owned(), 0)];
        let near = |fee| [("Nội thành".to_owned(), fee)].into_iter().chain(far.clone()).collect::<Vec<_>>();
        assert_eq!(quote(Some("79")).await, far);
        assert_eq!(quote(Some("01")).await, near(15_000));
        assert_eq!(quote(None).await, near(15_000), "chưa biết tỉnh thì hiện hết");
        ok(&store, "", "POST", "/orders/cart/lines", Some(json!({"cart_key": cart, "variant_id": pan, "quantity": 2}))).await;
        assert_eq!(quote(Some("01")).await, near(0));
    })
    .await
    .unwrap();
}

/// Quá nhiều đơn từ một nơi thì phải chờ; người đăng nhập đếm theo tài khoản.
#[tokio::test]
async fn gioi_han_so_lan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let body = json!({"number": "DH1", "access_key": "x"});
        for _ in 0..120 {
            let (status, _) =
                call(&store, "", "POST", "/orders/guest/view", Some(body.clone())).await;
            assert_eq!(status.as_u16(), 404);
        }
        let expected = (429, "orders.too_many_requests");
        refused(&store, "", "POST", "/orders/guest/view", Some(body), expected).await;
        // Giỏ thì vẫn xem được.
        ok(&store, "", "POST", "/orders/cart/view", Some(json!({}))).await;
    })
    .await
    .unwrap();
}
