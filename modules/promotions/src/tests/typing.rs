//! Người mua gõ mã: gõ nhiều mã, dán từ tin nhắn, nhiều người sau cùng một địa chỉ mạng, kẻ dò sau máy chủ của website.
use autoxide_kernel::access::Principal;

use super::*;

async fn reasons(
    store: &Store,
    who: &str,
    cart: Option<&str>,
    codes: &[&str],
) -> (i64, Vec<String>) {
    let quote = store.quote(who, cart, typed(codes)).await;
    let refused = quote["refused_codes"].as_array().unwrap().iter();
    (
        minor(&quote, "discount_minor"),
        refused.map(|one| format!("{}:{}", text(&one["code"]), text(&one["reason"]))).collect(),
    )
}

async fn add_code(store: &Store, program: &str, code: &str, terms: Value) -> String {
    id(&ok(
        store,
        "boss",
        "POST",
        "/promotions/codes",
        Some(json!({"program_id": program, "code": code, "terms": terms})),
    )
    .await)
}

/// Mã chết và mã sống của cùng chương trình.
#[tokio::test]
async fn hai_ma_cua_mot_chuong_trinh() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (program, _) = store.runs_with_code("DEADONE", json!({}), json!({"max_uses": 1})).await;
        add_code(&store, &program, "MEMBERS", json!({"max_uses_per_buyer": 1})).await;
        add_code(&store, &program, "GOODONE", json!({})).await;
        store.guest_buys(&[(&pan, 1)], typed(&["DEADONE"])).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let missing = reasons(&store, "", Some(&cart), &["NOTHERE", "GOODONE"]).await;
        let dead = reasons(&store, "", Some(&cart), &["DEADONE", "GOODONE"]).await;
        let members = reasons(&store, "", Some(&cart), &["MEMBERS", "GOODONE"]).await;
        let after = reasons(&store, "", Some(&cart), &["GOODONE", "DEADONE"]).await;
        assert_eq!(missing, (10_000, vec!["NOTHERE:not_usable".to_owned()]));
        assert_eq!(dead, (10_000, vec!["DEADONE:not_usable".to_owned()]));
        assert_eq!(members, (10_000, vec!["MEMBERS:not_usable".to_owned()]));
        assert_eq!(after, dead, "thứ tự gõ không đổi gì");
        // Hai mã cùng dùng được thì chỉ một mã được tính, và người mua biết vì sao mã kia không.
        add_code(&store, &program, "ALSO", json!({})).await;
        let both = reasons(&store, "", Some(&cart), &["GOODONE", "ALSO"]).await;
        assert_eq!(both, (10_000, vec!["ALSO:not_combined".to_owned()]));
    })
    .await
    .unwrap();
}

/// Chương trình công khai, mã riêng.
#[tokio::test]
async fn ma_rieng_cua_chuong_trinh_cong_khai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (program, _) =
            store.runs_with_code("PUBLICONE", json!({"listed": true}), json!({})).await;
        add_code(&store, &program, "VIPLAN", json!({"max_uses": 1})).await;
        store.guest_buys(&[(&pan, 1)], typed(&["VIPLAN"])).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let missing = reasons(&store, "", Some(&cart), &["VIPMINH"]).await;
        let real = reasons(&store, "", Some(&cart), &["VIPLAN"]).await;
        assert_eq!(real.1[0].split(':').nth(1), missing.1[0].split(':').nth(1));
    })
    .await
    .unwrap();
}

/// Mã phí giao mà ngân sách không đủ cho phí này: biết phí rồi thì trả lời như mã không có. Chưa chọn cách giao thì chưa từ chối, vì với phí nhỏ hơn nó vẫn dùng được.
#[tokio::test]
async fn ma_phi_giao_thieu_ngan_sach() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let free = json!({"title": "Miễn phí giao", "budget_minor": 20_000, "benefit": {"kind": "shipping_percent", "percent": "100"}});
        store.runs_with_code("SHIPX", free, json!({})).await;
        store.fills("lan", &[(&pan, 1)]).await;
        for code in ["SHIPX", "SHIPY"] {
            assert_eq!(reasons(&store, "lan", None, &[code]).await.1, [format!("{code}:not_usable")]);
        }
        let later = json!({"discount_codes": ["SHIPX"], "shipping_method": null});
        assert_eq!(store.quote("lan", None, later).await["refused_codes"], json!([]));
    })
    .await
    .unwrap();
}

/// Người mua thật gửi nhiều lần xem giỏ cùng lúc với mã ĐÚNG.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ma_dung_cung_luc_khong_khoa_ai() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        settle_in(&store, root(&store).as_uuid(), json!({"max_codes": 10})).await;
        let mut codes = Vec::new();
        for n in 0..5 {
            store
                .runs_with_code(
                    &format!("RIGHT{n}"),
                    json!({"benefit": {"kind": "amount", "percent": null, "amount_minor": 1000}}),
                    json!({}),
                )
                .await;
            codes.push(format!("RIGHT{n}"));
        }
        // 12 người vãng lai sau cùng một địa chỉ, mỗi người một giỏ, cùng gõ mã đúng.
        let mut carts = Vec::new();
        for _ in 0..12 {
            carts.push(store.guest_cart(&[(&pan, 1)]).await);
        }
        let tasks: Vec<_> = carts
            .iter()
            .cloned()
            .map(|cart| {
                let (store, clock, codes) = (store.clone(), store.clock().clone(), codes.clone());
                tokio::spawn(async move {
                    clock
                        .run(async {
                            let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
                            reasons(&store, "", Some(&cart), &codes).await
                        })
                        .await
                })
            })
            .collect();
        let mut refused = 0;
        for task in tasks {
            refused += usize::from(!task.await.unwrap().1.is_empty());
        }
        assert_eq!(refused, 0, "không ai gõ mã sai");
    })
    .await
    .unwrap();
}

/// Máy chủ website gọi hộ mọi người mua bằng một API key: kẻ dò mã chỉ khoá chính giỏ của nó.
#[tokio::test]
async fn mot_ke_do_khong_khoa_ca_website() {
    TestDatabase::run(async |test| {
        let site = Principal::new(Uuid::from_u128(0x517e), ["catalog.read".to_owned()])
            .via_api_key(Uuid::from_u128(0x99));
        let store =
            stock_up(people(builder(test)).principal("site", site).build().await.unwrap()).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("RIGHTONE", json!({}), json!({})).await;
        let quote = async |cart: &str, codes: &[String]| {
            let body = json!({"cart_key": cart, "discount_codes": codes});
            call(&store, "site", "POST", "/orders/checkout/quote", Some(body)).await
        };
        let bad = store.guest_cart(&[(&pan, 1)]).await;
        let honest = store.guest_cart(&[(&pan, 1)]).await;
        let first = quote(&honest, &["RIGHTONE".to_owned()]).await;
        assert_eq!(minor(&first.1["data"], "discount_minor"), 10_000, "{first:?}");
        let mut last = String::new();
        for n in 0..3 {
            let codes: Vec<String> = (0..10).map(|k| format!("BAD{n}X{k}")).collect();
            last = text(&quote(&bad, &codes).await.1["data"]["refused_codes"][0]["reason"]);
        }
        assert_eq!(last, "too_many_attempts");
        assert_eq!(
            quote(&bad, &["RIGHTONE".to_owned()]).await.1["data"]["refused_codes"][0]["reason"],
            "too_many_attempts"
        );
        let seen = quote(&honest, &["RIGHTONE".to_owned()]).await.1;
        assert_eq!(minor(&seen["data"], "discount_minor"), 10_000);
    })
    .await
    .unwrap();
}

/// Mã dán từ tin nhắn, có ký tự không nhìn thấy hay gạch dài.
#[tokio::test]
async fn ma_dan_tu_tin_nhan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("TET2027", json!({}), json!({})).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let mut bad = Vec::new();
        for code in [
            "TET2027",
            "tet 2027",
            "TET2027\u{200b}",
            "\u{feff}TET2027",
            "TET\u{2013}2027",
            "TET\u{2011}2027",
            "ＴＥＴ２０２７",
        ] {
            let seen = reasons(&store, "", Some(&cart), &[code]).await;
            if seen.0 == 0 {
                bad.push(code);
            }
        }
        assert!(bad.is_empty(), "{bad:?}");
        // Cùng một mã gõ hai kiểu là một mã, không phải mã thứ hai bị từ chối.
        let twice = reasons(&store, "", Some(&cart), &["TET2027", "tet-2027"]).await;
        assert_eq!(twice, (10_000, Vec::new()));
    })
    .await
    .unwrap();
}

/// Số câu SQL: mã không có so với mã có thật mà không dùng được.
#[tokio::test]
async fn so_cau_sql() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("USEDUP", json!({}), json!({"max_uses": 1})).await;
        store.guest_buys(&[(&pan, 1)], typed(&["USEDUP"])).await;
        store.fills("lan", &[(&pan, 1)]).await;
        reasons(&store, "lan", None, &["WARM"]).await;
        let mut counts = Vec::new();
        for code in ["MISSING", "USEDUP"] {
            let (seen, statements) = store.statements(reasons(&store, "lan", None, &[code])).await;
            assert_eq!(seen.1.len(), 1);
            counts.push(statements.len());
        }
        // Nhiều dòng hàng không làm nhiều câu hơn.
        let mut lines = vec![pan.clone()];
        for n in 0..8 {
            lines.push(store.goods(&format!("H{n}"), 10_000).await);
        }
        store.runs(json!({"title": "Tự"})).await;
        let one = store.guest_cart(&[(&pan, 1)]).await;
        let many: Vec<(&str, i64)> = lines.iter().map(|id| (id.as_str(), 1)).collect();
        let many = store.guest_cart(&many).await;
        let a = store.statements(store.quote("", Some(&one), json!({}))).await.1.len();
        let b = store.statements(store.quote("", Some(&many), json!({}))).await.1.len();
        assert_eq!(counts[0], counts[1], "thời gian trả lời không được nói mã nào có thật");
        assert_eq!(a, b);
    })
    .await
    .unwrap();
}

/// Mười mã dùng chung đã hết hạn không che mã thứ mười một còn dùng được.
#[tokio::test]
async fn ma_cu_khong_che_ma_moi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let program = store.runs(json!({"trigger": "code", "listed": true})).await;
        for n in 0..10 {
            add_code(
                &store,
                &program,
                &format!("OLD{n}"),
                json!({"expires_at": "2026-08-21T00:00:00Z"}),
            )
            .await;
        }
        add_code(&store, &program, "CURRENT", json!({})).await;
        store.clock().set(at("2026-08-22T00:00:00Z"));
        let shown =
            ok(&store, "", "GET", &format!("/promotions/public/programs/{program}"), None).await;
        assert_eq!(shown["codes"], json!(["CURRENT"]));
    })
    .await
    .unwrap();
}

/// Ngân sách còn lại không đủ cho một đơn thường mà chưa tới 95%: vẫn phải báo cửa hàng.
#[tokio::test]
async fn ngan_sach_het_som_thi_bao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs(json!({"budget_minor": 45_000})).await;
        for _ in 0..4 {
            store.guest_buys(&[(&pan, 1)], json!({})).await;
        }
        let fifth = store.guest_buys(&[(&pan, 1)], json!({})).await;
        assert_eq!(store.seen(&fifth).await["discounts"], json!([]));
        drain(&store).await;
        let sent = store
            .api::<FakeNotifier>()
            .unwrap()
            .sent()
            .iter()
            .filter(|one| one.kind == "promotions.programs_used_up")
            .count();
        assert_eq!(sent, 1);
    })
    .await
    .unwrap();
}

/// Mọi danh sách: đi hết các trang, hai chiều, có lọc: mỗi dòng đúng một lần.
#[tokio::test]
async fn phan_trang_moi_danh_sach() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (program, _) = store.runs_with_code("CODEA", json!({"listed": true}), json!({})).await;
        for n in 0..6 { add_code(&store, &program, &format!("MORE{n}"), json!({"active": n % 2 == 0})).await; }
        for n in 0..5 { store.runs(json!({"title": format!("T{n}"), "listed": true, "benefit": {"kind": "amount", "percent": null, "amount_minor": 100}})).await; }
        for n in 0..5 { ok(&store, "boss", "POST", "/promotions/code-batches", Some(json!({"program_id": program, "key": format!("k{n}"), "quantity": 2}))).await; }
        drain(&store).await;
        for n in 0..5 { let order = store.guest_buys(&[(&pan, 1)], typed(&["CODEA"])).await; if n == 0 { store.step(&order, "cancel").await; } }
        let root = root(&store).as_uuid();
        for uri in [
            "/promotions/programs?".to_owned(), "/promotions/programs?q=giam&".to_owned(), "/promotions/programs?status=active&".to_owned(), format!("/promotions/programs?org_id={root}&"),
            "/promotions/codes?".to_owned(), "/promotions/codes?active=true&".to_owned(), "/promotions/codes?active=false&".to_owned(), "/promotions/codes?used=false&".to_owned(), format!("/promotions/codes?program_id={program}&"),
            "/promotions/code-batches?".to_owned(), "/promotions/uses?".to_owned(), "/promotions/uses?status=held&".to_owned(), format!("/promotions/uses?program_id={program}&"), format!("/promotions/uses?org_id={root}&"),
            format!("/promotions/units/{root}/programs?"), "/promotions/public/programs?".to_owned(),
        ] {
            let mut both = Vec::new();
            for order in ["asc", "desc"] {
                let whole = call(&store, "boss", "GET", &format!("{uri}limit=200&order={order}"), None).await;
                assert_eq!(whole.0.as_u16(), 200, "{uri} {}", whole.1);
                let ids = |page: &Value| page["data"].as_array().unwrap().iter().map(id).collect::<Vec<_>>();
                let all = ids(&whole.1);
                let (mut seen, mut cursor) = (Vec::new(), None::<String>);
                loop {
                    let next = cursor.as_ref().map(|one| format!("&cursor={one}")).unwrap_or_default();
                    let page = call(&store, "boss", "GET", &format!("{uri}limit=2&order={order}{next}"), None).await.1;
                    seen.extend(ids(&page));
                    cursor = page["pagination"]["next_cursor"].as_str().map(str::to_owned);
                    if cursor.is_none() { break; }
                }
                assert_eq!(seen, all, "{uri} {order}");
                both.push(all);
            }
            let mut back = both[1].clone(); back.reverse();
            assert_eq!(both[0], back, "{uri}");
            assert!(both[0].len() > 1, "{uri}");
        }
        let report = get(&store, &format!("/promotions/programs/{program}/report")).await;
        assert_eq!((minor(&report, "held"), minor(&report, "released"), minor(&report, "discount_minor"), minor(&report, "codes"), minor(&report, "codes_used")), (4, 1, report["discount_minor"].as_i64().unwrap(), 17, 1));
        audit(&store).await;
    }).await.unwrap();
}

/// Mỗi người một mã riêng (đúng), sau cùng một địa chỉ mạng, cùng lúc.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn moi_nguoi_mot_ma_rieng_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        let (program, _) = store.runs_with_code("FIRST", json!({}), json!({})).await;
        let mut carts = Vec::new();
        for n in 0..40 {
            add_code(&store, &program, &format!("OWN{n}"), json!({"max_uses": 1})).await;
            carts.push(store.guest_cart(&[(&pan, 1)]).await);
        }
        let tasks: Vec<_> = carts
            .iter()
            .cloned()
            .enumerate()
            .map(|(n, cart)| {
                let (store, clock) = (store.clone(), store.clock().clone());
                tokio::spawn(async move {
                    clock
                        .run(async {
                            reasons(&store, "", Some(&cart), &[&format!("OWN{n}")]).await
                        })
                        .await
                })
            })
            .collect();
        let mut refused = 0;
        for task in tasks {
            refused += usize::from(!task.await.unwrap().1.is_empty());
        }
        store.clock().advance(Duration::from_mins(55));
        let much = reasons(&store, "", Some(&carts[0]), &["FIRST"]).await;
        assert!(much.1.is_empty() && refused == 0, "không ai gõ mã sai");
    })
    .await
    .unwrap();
}

/// Lần sinh mã của một chương trình đã đóng hẳn.
#[tokio::test]
async fn dong_chuong_trinh_thi_thoi_sinh_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let program = store.runs(json!({"trigger": "code"})).await;
        ok(
            &store,
            "boss",
            "POST",
            "/promotions/code-batches",
            Some(json!({"program_id": program, "key": "k", "quantity": 1200})),
        )
        .await;
        ok(
            &store,
            "boss",
            "POST",
            &format!("/promotions/programs/{program}/end"),
            Some(json!({"reason": "mistake"})),
        )
        .await;
        drain(&store).await;
        let report = get(&store, &format!("/promotions/programs/{program}/report")).await;
        assert_eq!(report["codes"], json!(0));
        let batches = call(&store, "boss", "GET", "/promotions/code-batches", None).await.1;
        assert_eq!(
            (&batches["data"][0]["status"], &batches["data"][0]["made"]),
            (&json!("done"), &json!(0))
        );
    })
    .await
    .unwrap();
}

#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

/// Nhập THỬ không ghi gì nên làm bao nhiêu lần cũng được: không được nói mã nào của chi nhánh khác có thật.
#[tokio::test]
async fn chay_thu_khong_do_duoc_ma() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let grants = [
            ("promotions.read", autoxide_kernel::access::Scope::Subtree),
            ("promotions.codes.manage", autoxide_kernel::access::Scope::Subtree),
        ];
        let app = builder(test)
            .user("boss", BOSS, &everything())
            .member("north", 0x1, tree.a, &grants)
            .publish_users()
            .provide::<dyn kit::Storage>(Arc::new(autoxide_testkit::MemoryStorage::new()))
            .build()
            .await
            .unwrap();
        app.clock().set(at(OPENING));
        let tree = tree.plant(&app.default_tenant()).await;
        settle_in(&app, tree.root.as_uuid(), json!({})).await;
        let a = runs_at(&app, tree.a.as_uuid(), json!({"trigger": "code"})).await;
        let b = runs_at(&app, tree.b.as_uuid(), json!({"trigger": "code"})).await;
        ok(
            &app,
            "boss",
            "POST",
            "/promotions/codes",
            Some(json!({"program_id": b, "code": "SECRET377", "terms": {"max_uses": 1}})),
        )
        .await;
        assert_eq!(call(&app, "north", "GET", "/promotions/codes", None).await.0.as_u16(), 403);
        let mut csv = "program_id,code\n".to_owned();
        for n in 0..1000 {
            csv.push_str(&format!("{a},SECRET{n}\n"));
        }
        let made = app
            .post("/api/v1/kernel/imports?importer=promotions.codes&dry_run=true")
            .token("north")
            .bytes(csv.into_bytes())
            .send()
            .await
            .unwrap();
        let own = format!("/kernel/imports/{}", id(&made.json()["data"]));
        drain(&app).await;
        let errors = call(&app, "north", "GET", &format!("{own}/errors?limit=100"), None).await.1;
        assert_eq!(errors["data"].as_array().unwrap().len(), 0);
    })
    .await
    .unwrap();
}
