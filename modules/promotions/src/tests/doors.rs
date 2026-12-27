//! Chống dò mã ở mọi cửa: một người một bộ đếm; phần mềm dùng API key đếm riêng.
use orders::api::Guesser;

use super::*;

async fn reasons(store: &Store, who: &str, codes: &[&str]) -> Vec<String> {
    let quote = store.quote(who, None, typed(codes)).await;
    quote["refused_codes"].as_array().unwrap().iter().map(|one| text(&one["reason"])).collect()
}

/// Số câu SQL của mã không có so với mã có thật mà bị từ chối vì từng lý do.
#[tokio::test]
async fn so_cau_theo_ly_do() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let big = json!({"min_amount_minor": 1_000_000});
        store.runs_with_code("DONLON", big.clone(), json!({})).await;
        let mut each = big.clone();
        merge(&mut each, json!({"max_uses_per_buyer": 1}));
        store.runs_with_code("MOINGUOI", each, json!({})).await;
        store.runs_with_code("MAMOINGUOI", big.clone(), json!({"max_uses_per_buyer": 1})).await;
        store.runs_with_code("NHOM", json!({"group_ids": [Uuid::now_v7()]}), json!({})).await;
        store
            .runs_with_code("HETHAN", json!({}), json!({"expires_at": "2026-08-20T00:00:00Z"}))
            .await;
        ok(&store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
        store.fills("lan", &[(&pan, 1)]).await;
        reasons(&store, "lan", &["WARM"]).await;
        let mut counts = Vec::new();
        for code in ["MISSING", "HETHAN", "DONLON", "MOINGUOI", "MAMOINGUOI", "NHOM"] {
            let (seen, statements) = store.statements(reasons(&store, "lan", &[code])).await;
            assert_eq!(seen, ["not_usable"], "{code}");
            counts.push((code, statements.len()));
        }
        assert!(counts.iter().all(|(_, count)| *count == counts[0].1), "{counts:?}");
    })
    .await
    .unwrap();
}

/// Bị dừng giữa chừng vì quá số mã xét cùng lúc thì các chỗ đã lấy trong lệnh đó có được trả không.
#[tokio::test]
async fn cho_dang_xet() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (service, tenant) = (service(&store), store.default_tenant());
        let one = Guesser::one("codes:ip:x");
        let ten: Vec<String> = (0..10).map(|n| format!("M{n}")).collect();
        // Sáu lệnh đang xét, chiếm đủ 60; lệnh thứ bảy bị từ chối vài giây, không phải một giờ.
        for _ in 0..6 {
            assert_eq!(service.guesses.enter(&tenant, one, &ten).await.unwrap(), None);
        }
        let wait = service.guesses.enter(&tenant, one, &ten).await.unwrap();
        assert!(wait.is_some_and(|seconds| seconds <= 5), "{wait:?}");
        for _ in 0..6 {
            service.guesses.leave(&tenant, one, &ten).await.unwrap();
        }
        store.clock().advance(Duration::from_secs(6));
        for _ in 0..200 {
            assert_eq!(service.guesses.enter(&tenant, one, &ten).await.unwrap(), None);
            service.guesses.leave(&tenant, one, &ten).await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Mỗi lệnh chín mã sai và một mã đúng, đi tới trần: tổng số mã sai được trả lời không quá hai mươi, và khoá đủ một giờ kể từ lúc khoá.
#[tokio::test]
async fn khoa_du_mot_gio() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("DUNGMA", json!({}), json!({})).await;
        store.fills("lan", &[(&pan, 1)]).await;
        // Gõ một mã đúng từ rất sớm: cửa sổ đếm của khoá "đang đóng" bắt đầu từ lúc này.
        assert!(reasons(&store, "lan", &["DUNGMA"]).await.is_empty());
        store.clock().advance(Duration::from_mins(59));
        let mut told = 0;
        for n in 0..6 {
            let mut codes: Vec<String> = (0..9).map(|k| format!("SAI{n}X{k}")).collect();
            codes.push("DUNGMA".to_owned());
            let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
            told += reasons(&store, "lan", &codes)
                .await
                .iter()
                .filter(|one| *one == "not_usable")
                .count();
        }
        assert!(told <= 20, "{told}");
        for minutes in [2, 30, 26] {
            store.clock().advance(Duration::from_mins(minutes));
            assert_eq!(
                reasons(&store, "lan", &["DUNGMA"]).await,
                ["too_many_attempts"],
                "{minutes}"
            );
        }
        store.clock().advance(Duration::from_mins(3));
        assert!(reasons(&store, "lan", &["DUNGMA"]).await.is_empty());
    })
    .await
    .unwrap();
}

/// Cùng một người dò ở ba chỗ (xem giỏ của mình, thử giỏ, nhập đơn hộ): chung một trần.
#[tokio::test]
async fn ba_cua_ba_tran() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.fills("boss", &[(&pan, 1)]).await;
        let root = root(&store).as_uuid();
        let mut told = 0;
        for n in 0..25 {
            let code = format!("A{n}XX");
            told += usize::from(reasons(&store, "boss", &[&code]).await == ["not_usable"]);
            let code = format!("B{n}XX");
            let seen = store.tries(&[(&pan, 1)], json!({"codes": [code]})).await;
            told += usize::from(seen["refused_codes"][0]["reason"] == "not_usable");
            let body = json!({"key": format!("k{n}"), "org_id": root, "name": "A", "phone": "0912345678", "shipping_method": store.pickup,
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}],
                "payment_method": "cod", "discount_codes": [format!("C{n}XX")]});
            let (_, answer) = call(&store, "boss", "POST", "/orders", Some(body)).await;
            told += usize::from(answer["code"] == "promotions.code_not_usable");
        }
        assert!(told <= 20, "một tài khoản được trả lời {told} mã sai trong một giờ");
    })
    .await
    .unwrap();
}

/// Phần mềm bán hàng dùng API key do quản lý lập: các quầy gõ sai 21 mã trong giờ (trần của nó là 20.000); quản lý gõ sai MỘT mã ở phiên của mình. Các quầy còn dùng được mã đúng không.
#[tokio::test]
async fn quan_ly_go_sai_mot_ma_khoa_moi_quay() {
    TestDatabase::run(async |test| {
        let boss = autoxide_kernel::access::Principal::new(Uuid::from_u128(0xc1e), ["orders.write".to_owned(), "orders.read".to_owned()]);
        let app = people(builder(test))
            .principal("manager", boss.clone())
            .principal("pos", boss.via_api_key(Uuid::from_u128(0x77)))
            .build()
            .await
            .unwrap();
        let store = stock_up(app).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("DUNGMA", json!({}), json!({})).await;
        let root = root(&store).as_uuid();
        let sells = async |who: &str, key: &str, code: &str| {
            let body = json!({"key": key, "org_id": root, "name": "A", "phone": "0912345678", "shipping_method": store.pickup,
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}],
                "payment_method": "cod", "discount_codes": [code]});
            let (status, answer) = call(&store, who, "POST", "/orders", Some(body)).await;
            (status.as_u16(), answer["code"].as_str().unwrap_or_default().to_owned())
        };
        for n in 0..21 {
            assert_eq!(sells("pos", &format!("p{n}"), &format!("SAI{n}")).await, (409, "promotions.code_not_usable".to_owned()));
        }
        assert_eq!(sells("pos", "ok1", "DUNGMA").await.0, 200);
        let one = sells("manager", "m1", "NHAM").await;
        let after = sells("pos", "ok2", "DUNGMA").await;
        assert_eq!((one, after), ((409, "promotions.code_not_usable".to_owned()), (200, String::new())));
    })
    .await
    .unwrap();
}

/// Số câu SQL của mã không có so với MỌI lý do khác mà câu trả lời là `not_usable`.
#[tokio::test]
async fn so_cau_moi_ly_do() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let nothing = json!({});
        store.runs_with_code("HETLUOT", json!({"max_uses": 1}), nothing.clone()).await;
        store.runs_with_code("MAHETLUOT", nothing.clone(), json!({"max_uses": 1})).await;
        store.guest_buys(&[(&pan, 1)], typed(&["HETLUOT"])).await;
        store.guest_buys(&[(&pan, 1)], typed(&["MAHETLUOT"])).await;
        store.runs_with_code("MOTNGUOI", json!({"max_uses_per_buyer": 1}), nothing.clone()).await;
        store.runs_with_code("DAUTIEN", json!({"first_order": true}), nothing.clone()).await;
        ok(&store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
        store.buys("lan", &[(&pan, 1)], typed(&["MOTNGUOI"])).await;
        let (paused, _) = store.runs_with_code("DUNGLAI", nothing.clone(), nothing.clone()).await;
        ok(
            &store,
            "boss",
            "POST",
            &format!("/promotions/programs/{paused}/pause"),
            Some(json!({"reason": "mistake"})),
        )
        .await;
        store
            .runs_with_code(
                "TUONGLAI",
                json!({"starts_at": "2026-08-25T00:00:00Z"}),
                nothing.clone(),
            )
            .await;
        store.runs_with_code("TATMA", nothing.clone(), json!({"active": false})).await;
        store
            .runs_with_code(
                "NHOMKHAC",
                json!({"group_ids": [Uuid::now_v7()], "listed": false}),
                nothing.clone(),
            )
            .await;
        store.runs_with_code("HANGKHAC", json!({"min_quantity": 9}), nothing.clone()).await;
        let ship = json!({"benefit": {"kind": "shipping_percent", "percent": "100"}});
        let mut large = ship.clone();
        merge(&mut large, json!({"min_amount_minor": 9_000_000}));
        store.runs_with_code("PHILON", large, nothing.clone()).await;
        store.fills("lan", &[(&pan, 1)]).await;
        reasons(&store, "lan", &["WARM"]).await;
        let mut counts = Vec::new();
        for code in [
            "MISSING",
            "HETLUOT",
            "MAHETLUOT",
            "MOTNGUOI",
            "DAUTIEN",
            "DUNGLAI",
            "TUONGLAI",
            "TATMA",
            "NHOMKHAC",
            "HANGKHAC",
            "PHILON",
        ] {
            let (seen, statements) = store.statements(reasons(&store, "lan", &[code])).await;
            assert_eq!(seen, ["not_usable"], "{code}");
            counts.push((code, statements.len()));
        }
        assert!(counts.iter().all(|(_, count)| *count == counts[0].1), "{counts:?}");
    })
    .await
    .unwrap();
}

/// "Một kẻ dò không khoá cả website": kẻ đó mở một nghìn giỏ, mỗi giỏ gõ hai mươi mã sai. Người mua khác, và quầy bán dùng API key khác của cùng tài khoản, có còn dùng được mã đúng.
#[tokio::test]
async fn mot_ke_nhieu_gio() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (service, tenant) = (service(&store), store.default_tenant());
        for cart in 0..1_001 {
            let buyer = format!("cart:{cart}");
            let one = Guesser::server("codes:key:web", Some(&buyer));
            let wrong: Vec<String> = (0..20).map(|n| format!("SAI{cart}X{n}")).collect();
            if service.guesses.judge(&tenant, one, &wrong).await.unwrap().is_some() {
                break;
            }
        }
        let honest = service
            .guesses
            .locked(&tenant, Guesser::server("codes:key:web", Some("cart:nguoikhac")))
            .await
            .unwrap();
        let till =
            service.guesses.locked(&tenant, Guesser::server("codes:key:web", None)).await.unwrap();
        assert_eq!((honest, till), (None, None));
    })
    .await
    .unwrap();
}

/// Như trên, qua đúng các cửa thật: website và quầy bán dùng hai API key KHÁC nhau của một tài khoản quản lý; kẻ dò gõ ở website, quầy và người mua khác có đặt được bằng mã đúng không.
#[tokio::test]
async fn mot_ke_nhieu_gio_khoa_ca_quay() {
    use orders::api::Typist;
    TestDatabase::run(async |test| {
        let admin = autoxide_kernel::access::Principal::new(Uuid::from_u128(0xc1e), ["orders.write".to_owned(), "orders.read".to_owned()]);
        let web = admin.clone().via_api_key(Uuid::from_u128(0x88));
        let app = people(builder(test))
            .principal("pos", admin.clone().via_api_key(Uuid::from_u128(0x77)))
            .principal("web", web.clone())
            .build()
            .await
            .unwrap();
        let store = stock_up(app).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("DUNGMA", json!({}), json!({})).await;
        let quote = async |code: &str| {
            let body = json!({"cart_key": null, "variant_id": pan, "quantity": 1});
            let cart = text(&ok(&store, "web", "POST", "/orders/cart/lines", Some(body)).await["cart_key"]);
            let seen = store.quote("web", Some(&cart), typed(&[code])).await;
            seen["refused_codes"].clone()
        };
        let sells = async |key: &str| {
            let body = json!({"key": key, "org_id": root(&store).as_uuid(), "name": "A", "phone": "0912345678", "shipping_method": store.pickup,
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}],
                "payment_method": "cod", "discount_codes": ["DUNGMA"]});
            call(&store, "pos", "POST", "/orders", Some(body)).await.0.as_u16()
        };
        let before = (quote("DUNGMA").await, sells("1").await);
        // Kẻ dò: mỗi giỏ hai mươi mã sai, đúng thứ `quote` gọi sau khi xét mã. Hai giỏ cuối đi qua REST.
        let (service, tenant, typist) = (service(&store), store.default_tenant(), Typist::of(&web));
        for cart in 0..1_000 {
            let buyer = format!("cart:{cart}");
            let wrong: Vec<String> = (0..20).map(|n| format!("SAI{cart}X{n}")).collect();
            service.guesses.judge(&tenant, typist.guesser(Some(&buyer)), &wrong).await.unwrap();
        }
        quote("SAINUA").await;
        let after = (quote("DUNGMA").await, sells("2").await);
        assert_eq!(before, after, "một kẻ dò khoá cả website và mọi quầy");
    })
    .await
    .unwrap();
}

/// Một lệnh bị dừng vì quá số mã xét cùng lúc có trả lại các chỗ nó vừa lấy không: 55 chỗ đang giữ, lệnh mười mã lấy 5 rồi bị từ chối.
#[tokio::test]
async fn cho_ro_ri() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (service, tenant) = (service(&store), store.default_tenant());
        let one = Guesser::one("codes:ip:x");
        let codes = |count: usize| -> Vec<String> { (0..count).map(|n| format!("M{n}")).collect() };
        // Mỗi vòng: 55 chỗ đang giữ thật, lệnh mười mã bị từ chối, rồi 55 chỗ được trả.
        for _ in 0..3 {
            assert_eq!(service.guesses.enter(&tenant, one, &codes(55)).await.unwrap(), None);
            assert!(service.guesses.enter(&tenant, one, &codes(10)).await.unwrap().is_some());
            service.guesses.leave(&tenant, one, &codes(55)).await.unwrap();
            store.clock().advance(Duration::from_secs(6));
            assert_eq!(
                service.guesses.enter(&tenant, one, &codes(60)).await.unwrap(),
                None,
                "không ai đang xét mã nào"
            );
            service.guesses.leave(&tenant, one, &codes(60)).await.unwrap();
        }
    })
    .await
    .unwrap();
}
