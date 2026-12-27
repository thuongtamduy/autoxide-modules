//! Mã giảm giá: mã chung, mã dùng một lần, sinh hàng loạt, sửa, tra, và đi vào đơn.

use super::*;

const NEW: &str = "/promotions/codes";

/// Mã chung: gõ kiểu nào cũng được, đơn ghi đúng mã, huỷ đơn thì trả lượt.
#[tokio::test]
async fn ma_chung() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (program, code) = store.runs_with_code("he 2026", json!({}), json!({})).await;
        let seen = get(&store, &format!("{NEW}/{code}")).await;
        assert_eq!((&seen["code"], &seen["max_uses"]), (&json!("HE2026"), &json!(null)));
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        assert_eq!(minor(&store.quote("", Some(&cart), json!({})).await, "discount_minor"), 0);
        for raw in ["HE2026", " he-20 26 "] {
            let quote = store.quote("", Some(&cart), typed(&[raw])).await;
            assert_eq!(minor(&quote, "discount_minor"), 10_000);
            assert_eq!(
                (&quote["discounts"][0]["code"], &quote["refused_codes"]),
                (&json!(raw.trim()), &json!([]))
            );
        }
        let order = store.checks_out("", Some(&cart), typed(&["he2026"])).await;
        let used = async || {
            (
                counted(&store, &program).await,
                minor(&get(&store, &format!("{NEW}/{code}")).await, "used_count"),
            )
        };
        assert_eq!(used().await, ((1, 10_000), 1));
        store.step(&order, "cancel").await;
        assert_eq!(used().await, ((0, 0), 0));
        let uses =
            call(&store, "boss", "GET", &format!("/promotions/uses?code_id={code}"), None).await.1;
        assert_eq!(
            (&uses["data"][0]["status"], &uses["data"][0]["order_id"]),
            (&json!("released"), &order["id"])
        );
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mã dùng một lần: đơn thứ hai bị từ chối bằng cùng một câu với mã không tồn tại; đơn đầu huỷ thì dùng lại được.
#[tokio::test]
async fn ma_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("MOTLAN", json!({}), json!({"max_uses": 1})).await;
        let first = store.guest_buys(&[(&pan, 1)], typed(&["MOTLAN"])).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let mut order = store.order("k2", 130_000);
        merge(&mut order, json!({"cart_key": cart, "discount_codes": ["MOTLAN"]}));
        let place = async |order: &Value| {
            call(&store, "", "POST", "/orders/checkout", Some(order.clone())).await
        };
        let (status, used_up) = place(&order).await;
        let mut unknown = order.clone();
        unknown["discount_codes"] = json!(["KHONGCO"]);
        let (_, never) = place(&unknown).await;
        assert_eq!(
            (status.as_u16(), &used_up["code"]),
            (409, &json!("promotions.code_not_usable"))
        );
        for part in ["code", "detail", "title", "status"] {
            assert_eq!(used_up[part], never[part]);
        }
        store.step(&first, "cancel").await;
        order["expected_total_minor"] = json!(120_000);
        let (status, answer) = place(&order).await;
        assert!(status.is_success(), "{answer}");
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Mã có hạn riêng, giới hạn mỗi người riêng, và tắt được.
#[tokio::test]
async fn dieu_kien_rieng_cua_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (_, code) = store
            .runs_with_code(
                "LAN1",
                json!({}),
                json!({"max_uses_per_buyer": 1, "expires_at": "2026-08-21T00:00:00Z"}),
            )
            .await;
        let reason = async |who: &str, cart: Option<&str>| {
            let quote = store.quote(who, cart, typed(&["LAN1"])).await;
            quote["refused_codes"][0]["reason"].as_str().unwrap_or("ok").to_owned()
        };
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        // Chưa đăng nhập: câu trả lời vẫn không nói mã có thật.
        assert_eq!(reason("", Some(&cart)).await, "not_usable");
        store.fills("lan", &[(&pan, 1)]).await;
        assert_eq!(reason("lan", None).await, "ok");
        store.checks_out("lan", None, typed(&["LAN1"])).await;
        store.fills("lan", &[(&pan, 1)]).await;
        assert_eq!(reason("lan", None).await, "not_usable");
        store.fills("minh", &[(&pan, 1)]).await;
        assert_eq!(reason("minh", None).await, "ok");
        let uri = format!("{NEW}/{code}");
        let set = async |terms: Value| {
            ok(&store, "boss", "PUT", &uri, Some(json!({"terms": terms}))).await
        };
        set(json!({"active": false})).await;
        assert_eq!(reason("minh", None).await, "not_usable");
        let on = set(json!({"expires_at": "2026-08-21T00:00:00Z", "note": "bật lại"})).await;
        assert_eq!(
            (&on["active"], &on["max_uses_per_buyer"], &on["code"]),
            (&json!(true), &json!(null), &json!("LAN1"))
        );
        assert_eq!(reason("minh", None).await, "ok");
        store.clock().set(at("2026-08-21T00:00:00Z"));
        assert_eq!(reason("minh", None).await, "not_usable");
        // Một lượt dùng không làm hỏng phiên bản người ta đang sửa.
        let version = text(&on["version"]);
        let body = Some(json!({"terms": {}}));
        assert!(call_at(&store, "boss", "PUT", &uri, &version, body.clone()).await.0.is_success());
        assert_eq!(call_at(&store, "boss", "PUT", &uri, &version, body).await.0.as_u16(), 412);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hai mã mà chỉ được dùng một: giữ mã lợi hơn, mã kia được nói thẳng là không cộng được; cửa hàng cho cộng thì cả hai.
#[tokio::test]
async fn cong_don_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("MUOI", json!({}), json!({})).await;
        store.runs_with_code("BAMUOI", json!({"title": "Bớt 30.000", "benefit": {"kind": "amount", "percent": null, "amount_minor": 30_000}}), json!({})).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let both = typed(&["MUOI", "BAMUOI"]);
        let quote = store.quote("", Some(&cart), both.clone()).await;
        assert_eq!(minor(&quote, "discount_minor"), 30_000);
        assert_eq!(quote["refused_codes"], json!([{"code": "MUOI", "reason": "not_combined"}]));
        let mut order = store.order("k", 100_000);
        merge(&mut order, both.clone());
        order["cart_key"] = json!(cart);
        refused(&store, "", "POST", "/orders/checkout", Some(order), (409, "promotions.code_not_combined")).await;
        settle_in(&store, root(&store).as_uuid(), json!({"max_codes": 2, "max_percent": "35"})).await;
        let quote = store.quote("", Some(&cart), both).await;
        // 10% trước (lập trước), rồi 30.000 trên 90.000 còn lại, tới trần 35% của đơn.
        assert_eq!(minor(&quote, "discount_minor"), 35_000);
        assert!(text(&quote["discounts"][1]["explanation"]).contains("tới mức tối đa của một đơn"));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mã giảm phí giao dùng cùng mã giảm hàng; nhận tại cửa hàng thì nói rõ là không có phí để giảm.
#[tokio::test]
async fn ma_phi_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("MUOI", json!({}), json!({})).await;
        let ship = json!({"title": "Miễn phí giao", "benefit": {"kind": "shipping_percent", "percent": "100"}, "min_amount_minor": 100_000});
        store.runs_with_code("FREESHIP", ship, json!({})).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let quote = store.quote("", Some(&cart), typed(&["FREESHIP", "MUOI"])).await;
        assert_eq!((minor(&quote, "total_minor"), &quote["refused_codes"]), (90_000, &json!([])));
        let pickup = json!({"shipping_method": store.pickup, "discount_codes": ["FREESHIP"]});
        let quote = store.quote("", Some(&cart), pickup).await;
        assert_eq!(quote["refused_codes"], json!([{"code": "FREESHIP", "reason": "no_delivery_fee"}]));
        // Chưa đủ giá trị đơn thì cũng như mã không có.
        let cheap = store.goods("COC", 50_000).await;
        let small = store.guest_cart(&[(&cheap, 1)]).await;
        for change in [json!({}), json!({"shipping_method": null}), json!({"shipping_method": store.pickup})] {
            let mut change = change;
            change["discount_codes"] = json!(["FREESHIP"]);
            let quote = store.quote("", Some(&small), change).await;
            assert_eq!(quote["refused_codes"], json!([{"code": "FREESHIP", "reason": "not_usable"}]));
        }
        let order = store.checks_out("", Some(&cart), typed(&["FREESHIP", "MUOI"])).await;
        assert_eq!(minor(&store.seen(&order).await["amounts"], "total_minor"), 90_000);
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Sinh hàng loạt: đủ số, không trùng, đúng khuôn, gọi lại cùng khoá không sinh thêm.
#[tokio::test]
async fn sinh_hang_loat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({"trigger": "code"})).await;
        let uri = "/promotions/code-batches";
        let body =
            json!({"program_id": program, "key": "thu-1", "quantity": 1_203, "prefix": "tet"});
        let batch = ok(&store, "boss", "POST", uri, Some(body.clone())).await;
        assert_eq!(
            (&batch["status"], &batch["made"], &batch["prefix"]),
            (&json!("queued"), &json!(0), &json!("TET"))
        );
        assert_eq!(ok(&store, "boss", "POST", uri, Some(body.clone())).await["id"], batch["id"]);
        let mut other = body.clone();
        other["quantity"] = json!(5);
        refused(&store, "boss", "POST", uri, Some(other), (409, "promotions.batch_key_used")).await;
        drain(&store).await;
        let done = get(&store, &format!("{uri}/{}", id(&batch))).await;
        assert_eq!((&done["status"], &done["made"]), (&json!("done"), &json!(1_203)));
        assert_eq!(ok(&store, "boss", "POST", uri, Some(body)).await["made"], json!(1_203));
        drain(&store).await;
        let (mut codes, mut cursor) = (Vec::new(), String::new());
        loop {
            let uri = format!("{NEW}?batch_id={}&limit=200{cursor}", id(&batch));
            let page = call(&store, "boss", "GET", &uri, None).await.1;
            codes.extend(page["data"].as_array().unwrap().iter().map(|one| text(&one["code"])));
            let Some(next) = page["pagination"]["next_cursor"].as_str() else { break };
            cursor = format!("&cursor={next}");
        }
        assert_eq!(codes.len(), 1_203);
        assert!(codes.iter().all(|one| one.len() == 15 && one.starts_with("TET")));
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), 1_203);
        // Một mã trong đó dùng được đúng một lần.
        store.guest_buys(&[(&pan, 1)], typed(&[&codes[7].to_lowercase()])).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let quote = store.quote("", Some(&cart), typed(&[&codes[7]])).await;
        assert_eq!(quote["refused_codes"][0]["reason"], "not_usable");
        let used =
            call(&store, "boss", "GET", &format!("{NEW}?program_id={program}&used=true"), None)
                .await
                .1;
        assert_eq!(used["data"].as_array().unwrap().len(), 1);
        audit(&store).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn kiem_dau_vao_cua_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let program = store.runs(json!({"trigger": "code"})).await;
        let own = |code: &str, terms: Value| Some(json!({"program_id": program, "code": code, "terms": terms}));
        ok(&store, "boss", "POST", NEW, own("ABC", json!({}))).await;
        refused(&store, "boss", "POST", NEW, own(" a-b c", json!({})), (409, "promotions.code_exists")).await;
        let wrong = refused(&store, "boss", "POST", NEW, own("tết", json!({"max_uses": 0, "note": "x".repeat(201)})), (422, "validation_failed")).await;
        assert_eq!(problems(&wrong), ["code:format", "max_uses:range", "note:length"]);
        let plain = store.runs(json!({})).await;
        let body = json!({"program_id": plain, "code": "XYZ", "terms": {}});
        refused(&store, "boss", "POST", NEW, Some(body), (409, "promotions.program_needs_no_code")).await;
        let batch = json!({"program_id": program, "key": "k", "quantity": 100_001, "prefix": "QUÀ", "length": 9, "max_uses": 0});
        let wrong = refused(&store, "boss", "POST", "/promotions/code-batches", Some(batch), (422, "validation_failed")).await;
        assert_eq!(problems(&wrong), ["quantity:range", "length:range", "prefix:format", "max_uses:range"]);
        let found = ok(&store, "boss", "POST", "/promotions/codes/search", Some(json!({"code": "a b c"}))).await;
        assert_eq!(found["code"], "ABC");
        refused(&store, "boss", "POST", "/promotions/codes/search", Some(json!({"code": "NOPE"})), (404, "promotions.code_not_found")).await;
        // Chương trình đã đóng thì không nhận mã nữa.
        ok(&store, "boss", "POST", &format!("/promotions/programs/{program}/end"), Some(json!({"reason": "other"}))).await;
        refused(&store, "boss", "POST", NEW, own("DEF", json!({})), (409, "promotions.program_finished")).await;
    })
    .await
    .unwrap();
}

/// Bỏ hẳn một mã: không ai dùng được nữa, chữ của nó trống cho chương trình khác, đơn cũ giữ khoản giảm và lượt vẫn đếm.
#[tokio::test]
async fn bo_han_mot_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (program, code) = store.runs_with_code("TET", json!({}), json!({})).await;
        let own = |code: &str| Some(json!({"program_id": program, "code": code, "terms": {}}));
        let spare = id(&ok(&store, "boss", "POST", NEW, own("CHUADUNG")).await);
        let order = store.guest_buys(&[(&pan, 1)], typed(&["TET"])).await;
        refused(
            &store,
            "reader",
            "DELETE",
            &format!("{NEW}/{code}"),
            None,
            (403, "permission_denied"),
        )
        .await;
        for id in [&code, &spare] {
            let (status, answer) =
                call(&store, "boss", "DELETE", &format!("{NEW}/{id}"), None).await;
            assert_eq!(status.as_u16(), 204, "{answer}");
        }
        // Mã chưa ai dùng thì mất hẳn; mã đã dùng thì dòng còn, không còn chữ, và không sửa, không bật lại được.
        refused(
            &store,
            "boss",
            "GET",
            &format!("{NEW}/{spare}"),
            None,
            (404, "promotions.code_not_found"),
        )
        .await;
        let seen = get(&store, &format!("{NEW}/{code}")).await;
        assert_eq!(
            (&seen["code"], &seen["active"], &seen["used_count"]),
            (&json!(null), &json!(false), &json!(1))
        );
        let again = Some(json!({"terms": {"active": true}}));
        refused(
            &store,
            "boss",
            "PUT",
            &format!("{NEW}/{code}"),
            again,
            (404, "promotions.code_not_found"),
        )
        .await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        for raw in ["TET", &format!("-{}", code.replace('-', ""))] {
            let quote = store.quote("", Some(&cart), typed(&[raw])).await;
            assert_eq!(quote["refused_codes"][0]["reason"], "not_usable", "{raw}");
        }
        // Chữ TET dùng lại được; huỷ đơn cũ vẫn trả lượt vào mã cũ.
        ok(&store, "boss", "POST", NEW, own("TET")).await;
        store.step(&order, "cancel").await;
        assert_eq!(minor(&get(&store, &format!("{NEW}/{code}")).await, "used_count"), 0);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Câu giải thích chép vào đơn theo ngôn ngữ của người mua: không nói thì theo hồ sơ của họ.
#[tokio::test]
async fn ngon_ngu_theo_ho_so() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs(json!({"title_en": "Ten percent off"})).await;
        let me = json!({"name": "Lan Example", "email": "lan@example.com", "phone": "0912345678", "locale": "en"});
        ok(&store, "lan", "PATCH", "/customers/me", Some(me)).await;
        store.fills("lan", &[(&pan, 1)]).await;
        let quote = store.quote("lan", None, json!({})).await;
        assert_eq!(quote["discounts"][0]["label"], "Ten percent off", "{quote}");
    })
    .await
    .unwrap();
}
