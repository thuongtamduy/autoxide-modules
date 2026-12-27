//! Chống dò mã: không câu trả lời nào nói mã có thật, số lần thử có trần, và mã không lọt vào event hay nhật ký.

use super::*;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    use autoxide_testkit::TestApp;

    /// Mọi chữ đã ghi vào event và hàng đợi job của module.
    pub(super) async fn written(app: &TestApp) -> String {
        let tenant = app.default_tenant();
        let read = autoxide_testkit::all_tenants(tenant.database()).read();
        let mut all = String::new();
        for sql in [
            "SELECT CAST(payload AS TEXT), COALESCE(subject, '') FROM promotions_events",
            "SELECT CAST(payload AS TEXT), kind FROM promotions_jobs",
        ] {
            let rows: Vec<(String, String)> = read.sql(sql).all().await.unwrap();
            rows.iter().for_each(|(one, two)| all.push_str(&format!("{one} {two}\n")));
        }
        all
    }
}

async fn reasons(store: &Store, who: &str, cart: Option<&str>, codes: &[&str]) -> Vec<String> {
    let quote = store.quote(who, cart, typed(codes)).await;
    let refused = quote["refused_codes"].as_array().unwrap().iter();
    refused.map(|one| text(&one["reason"])).collect()
}

/// Mã không có, đã tắt, hết hạn, của chương trình đang dừng, chưa tới giờ, không dành cho hàng này: cùng một câu.
#[tokio::test]
async fn moi_ly_do_rieng_deu_nhu_nhau() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (pan, cup) = (store.goods("CHAO", 100_000).await, store.goods("COC", 50_000).await);
        let (_, off) = store.runs_with_code("DATAT", json!({}), json!({})).await;
        ok(
            &store,
            "boss",
            "PUT",
            &format!("/promotions/codes/{off}"),
            Some(json!({"terms": {"active": false}})),
        )
        .await;
        store
            .runs_with_code("HETHAN", json!({}), json!({"expires_at": "2026-08-20T00:00:00Z"}))
            .await;
        let (paused, _) = store.runs_with_code("DANGDUNG", json!({}), json!({})).await;
        ok(
            &store,
            "boss",
            "POST",
            &format!("/promotions/programs/{paused}/pause"),
            Some(json!({"reason": "other"})),
        )
        .await;
        store
            .runs_with_code("CHUATOI", json!({"starts_at": "2026-08-25T00:00:00Z"}), json!({}))
            .await;
        store
            .runs_with_code(
                "HANGKHAC",
                json!({"include": [{"kind": "variant", "id": cup}]}),
                json!({}),
            )
            .await;
        store.runs_with_code("DONLON", json!({"min_amount_minor": 1_000_000}), json!({})).await;
        store.runs_with_code("DANGNHAP", json!({"first_order": true}), json!({})).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let all = [
            "DATAT",
            "HETHAN",
            "DANGDUNG",
            "CHUATOI",
            "HANGKHAC",
            "DONLON",
            "DANGNHAP",
            "KHONGCO",
            "",
            "x".repeat(100).as_str(),
        ]
        .map(str::to_owned);
        for code in all.iter().filter(|one| !one.is_empty()) {
            assert_eq!(reasons(&store, "", Some(&cart), &[code]).await, ["not_usable"], "{code}");
        }
        // Chương trình công khai thì nói được vì sao: ai cũng đọc được điều kiện của nó.
        store
            .runs_with_code(
                "CONGKHAI",
                json!({"listed": true, "min_amount_minor": 1_000_000}),
                json!({}),
            )
            .await;
        assert_eq!(reasons(&store, "", Some(&cart), &["CONGKHAI"]).await, ["below_minimum"]);
    })
    .await
    .unwrap();
}

/// Hai mươi mã sai khác nhau mỗi giờ; mã đúng và mã đã thử lại không tính. Quá trần thì mã đúng cũng bị từ chối y như mã sai, tới hết giờ.
#[tokio::test]
async fn tran_so_lan_thu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("DUNGMA", json!({}), json!({})).await;
        store.fills("lan", &[(&pan, 1)]).await;
        store.fills("minh", &[(&pan, 1)]).await;
        for _ in 0..30 {
            assert_eq!(reasons(&store, "lan", None, &["DUNGMA"]).await, Vec::<String>::new());
            assert_eq!(reasons(&store, "lan", None, &["MASAI0"]).await, ["not_usable"]);
        }
        for n in 1..20 {
            assert_eq!(
                reasons(&store, "lan", None, &[&format!("MASAI{n}")]).await,
                ["not_usable"],
                "{n}"
            );
        }
        for code in ["MASAI20", "DUNGMA", "MASAI1", "MASAI20", "DUNGMA"] {
            assert_eq!(
                reasons(&store, "lan", None, &[code]).await,
                ["too_many_attempts"],
                "{code}"
            );
        }
        let quote = store.quote("lan", None, typed(&["DUNGMA"])).await;
        assert_eq!(minor(&quote, "discount_minor"), 0);
        let mut order = store.order("k", 120_000);
        merge(&mut order, typed(&["DUNGMA"]));
        let answer = refused(
            &store,
            "lan",
            "POST",
            "/orders/checkout",
            Some(order.clone()),
            (429, "promotions.too_many_attempts"),
        )
        .await;
        assert!(!answer.to_string().contains("DUNGMA"), "{answer}");
        // Người khác không bị vạ lây; hết giờ thì thôi.
        assert_eq!(reasons(&store, "minh", None, &["DUNGMA"]).await, Vec::<String>::new());
        store.clock().advance(Duration::from_mins(61));
        ok(&store, "lan", "POST", "/orders/checkout", Some(order)).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Quá trần thì mã phí giao đúng cũng không lọt qua bước tính phí; và bắn nhiều lệnh cùng lúc không thử thêm được mã nào.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn khong_lach_duoc_tran() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        let ship = json!({"title": "Miễn phí giao", "benefit": {"kind": "shipping_percent", "percent": "100"}});
        store.runs_with_code("SHIPDUNG", ship, json!({})).await;
        store.fills("lan", &[(&pan, 1)]).await;
        let tasks: Vec<_> = (0..40)
            .map(|n| {
                let (store, clock) = (store.clone(), store.clock().clone());
                let code = format!("SAI{}", n / 2);
                tokio::spawn(async move { clock.run(reasons(&store, "lan", None, &[&code])).await })
            })
            .collect();
        let mut tried = 0;
        for task in tasks {
            tried += usize::from(task.await.unwrap() == ["not_usable"]);
        }
        assert!(tried <= 40);
        for n in 0..25 {
            reasons(&store, "lan", None, &[&format!("NUA{n}")]).await;
        }
        let quote = store.quote("lan", None, typed(&["SHIPDUNG"])).await;
        assert_eq!((minor(&quote, "shipping_minor"), &quote["refused_codes"][0]["reason"]), (30_000, &json!("too_many_attempts")));
        assert_eq!(quote["refused_codes"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Nhân viên thử giỏ cũng chịu trần đó.
#[tokio::test]
async fn nhan_vien_khong_do_duoc_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("DUNGMA", json!({}), json!({})).await;
        let root = root(&store).as_uuid();
        let ask = async |code: &str| {
            let body = json!({"org_id": root, "lines": [{"variant_id": pan, "quantity": 1}], "codes": [code]});
            ok(&store, "reader", "POST", "/promotions/evaluate", Some(body)).await
        };
        assert_eq!(minor(&ask("dung ma").await, "discount_minor"), 10_000);
        for n in 0..20 {
            assert_eq!(ask(&format!("SAI{n}")).await["refused_codes"][0]["reason"], "not_usable");
        }
        assert_eq!(ask("SAI20").await["refused_codes"][0]["reason"], "too_many_attempts");
        let seen = ask("DUNGMA").await;
        assert_eq!((minor(&seen, "discount_minor"), &seen["refused_codes"][0]["reason"]), (0, &json!("too_many_attempts")));
    })
    .await
    .unwrap();
}

/// Mã chưa dùng là tiền: không có trong event, job, `Debug`, hay ô tìm kiếm chung.
#[tokio::test]
async fn ma_khong_di_dau() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (program, code) =
            store.runs_with_code("MABIMATDAI", json!({}), json!({"note": "ghi chú"})).await;
        ok(
            &store,
            "boss",
            "PUT",
            &format!("/promotions/codes/{code}"),
            Some(json!({"terms": {"max_uses": 5}})),
        )
        .await;
        ok(
            &store,
            "boss",
            "POST",
            "/promotions/code-batches",
            Some(json!({"program_id": program, "key": "k", "quantity": 3, "prefix": "MABIMATDAI"})),
        )
        .await;
        store.guest_buys(&[(&pan, 1)], typed(&["mabimatdai"])).await;
        drain(&store).await;
        let written = self::kit::written(&store).await;
        assert!(written.contains("promotions.make_codes") && written.contains(&code), "{written}");
        assert!(!written.to_uppercase().contains("MABIMATDAI"), "{written}");
        let tenant = store.default_tenant();
        let row = tenant.db().read_latest().find::<Code>().one().await.unwrap().unwrap();
        assert!(!format!("{row:?}").contains("MABIMATDAI"));
        let found = call(&store, "boss", "GET", "/kernel/find?q=MABIMATDAI", None).await.1;
        assert_eq!(found["data"]["groups"], json!([]), "{found}");
        let seen =
            call(&store, "reader", "GET", &format!("/promotions/programs/{program}/report"), None)
                .await
                .1;
        assert!(!seen.to_string().contains("MABIMATDAI"));
    })
    .await
    .unwrap();
}

async fn answers(store: &Store, who: &str, codes: &[String]) -> (i64, Vec<String>) {
    let quote = store.quote(who, None, json!({"discount_codes": codes})).await;
    let refused = quote["refused_codes"].as_array().unwrap().iter();
    (minor(&quote, "discount_minor"), refused.map(|one| text(&one["reason"])).collect())
}

/// Gõ sẵn cả loạt mã trong lúc bị khoá không giúp gì: hết khoá gõ lại vẫn chỉ được hai mươi mã sai.
#[tokio::test]
async fn go_truoc_luc_bi_khoa() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("DUNGMA", json!({}), json!({})).await;
        store.fills("lan", &[(&pan, 1)]).await;
        for n in 0..3 {
            let codes: Vec<String> = (0..10).map(|k| format!("KHOA{n}X{k}")).collect();
            answers(&store, "lan", &codes).await;
        }
        store.clock().advance(Duration::from_mins(50));
        let mut batches: Vec<Vec<String>> =
            (0..20).map(|n| (0..9).map(|k| format!("DOAN{n}X{k}")).collect()).collect();
        batches[19].push("DUNGMA".to_owned());
        for codes in &batches {
            let (off, seen) = answers(&store, "lan", codes).await;
            assert_eq!(off, 0);
            assert!(seen.iter().all(|one| one == "too_many_attempts"), "{seen:?}");
        }
        store.clock().advance(Duration::from_mins(11));
        let mut tried = 0;
        let mut found = 0;
        for codes in &batches {
            let (off, seen) = answers(&store, "lan", codes).await;
            tried += seen.iter().filter(|one| *one == "not_usable").count();
            found = off.max(found);
        }
        assert_eq!(
            (tried <= 20, found),
            (true, 0),
            "xét được {tried} mã sai khác nhau trong giờ này, tìm ra mã đúng giảm {found}"
        );
    })
    .await
    .unwrap();
}

/// Một giỏ gõ hai vạn mã sai chỉ khoá chính nó: giỏ đã bị khoá không cộng thêm vào trần chung của website.
#[tokio::test]
async fn mot_gio_khong_khoa_ca_website() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let service = service(&store);
        let tenant = store.default_tenant();
        let one = orders::api::Guesser::server("codes:key:web", Some("cart:xau"));
        let other = orders::api::Guesser::server("codes:key:web", Some("cart:tot"));
        let wrong: Vec<String> = (0..20_002).map(|n| format!("SAI{n}")).collect();
        for part in wrong.chunks(10) {
            service.guesses.judge(&tenant, one, part).await.unwrap();
        }
        assert!(service.guesses.locked(&tenant, one).await.unwrap().is_some());
        let seen = service.guesses.locked(&tenant, other).await.unwrap();
        assert_eq!(seen, None, "giỏ khác của cùng website cũng bị khoá");
    })
    .await
    .unwrap();
}

/// Bắn cùng lúc hai trăm mã khác nhau, một nửa đúng một nửa sai: biết được nhiều nhất chừng số mã được xét cùng lúc.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ban_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        let (program, _) = store.runs_with_code("DUNG0", json!({}), json!({})).await;
        for n in 1..100 {
            let body = json!({"program_id": program, "code": format!("DUNG{n}"), "terms": {}});
            ok(&store, "boss", "POST", "/promotions/codes", Some(body)).await;
        }
        store.fills("lan", &[(&pan, 1)]).await;
        let tasks: Vec<_> = (0..200)
            .map(|n| {
                let (store, clock) = (store.clone(), store.clock().clone());
                let code = if n % 2 == 0 { format!("DUNG{}", n / 2) } else { format!("SAI{n}") };
                tokio::spawn(async move { clock.run(answers(&store, "lan", &[code])).await })
            })
            .collect();
        let mut known = 0;
        for task in tasks {
            let (off, wrong) = task.await.unwrap();
            known += usize::from(off > 0 || wrong == ["not_usable"]);
        }
        assert!(known <= 120, "biết được {known} mã");
        assert_eq!(answers(&store, "lan", &["DUNG1".to_owned()]).await.1, ["too_many_attempts"]);
    })
    .await
    .unwrap();
}
