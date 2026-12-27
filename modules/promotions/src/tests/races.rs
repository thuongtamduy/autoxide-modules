//! Ghi đồng thời thật trên cả hai database: nhiều lệnh chạy cùng lúc trên nhiều luồng, rồi [`audit`] soát lại từng lượt.

use super::*;

type Command = (&'static str, &'static str, String, Option<Value>);

/// Chạy mọi lệnh cùng lúc; trả (mã HTTP, thân) theo đúng thứ tự. Không lệnh nào được hỏng vì lỗi máy chủ.
async fn at_once(store: &Arc<Store>, commands: Vec<Command>) -> Vec<(u16, Value)> {
    let tasks: Vec<_> = commands
        .into_iter()
        .map(|(who, method, uri, body)| {
            let (store, clock) = (store.clone(), store.clock().clone());
            tokio::spawn(async move { clock.run(call(&store, who, method, &uri, body)).await })
        })
        .collect();
    let mut answers = Vec::new();
    for task in tasks {
        let (status, answer) = task.await.unwrap();
        assert!(status.as_u16() < 500, "{status}: {answer}");
        answers.push((status.as_u16(), answer));
    }
    answers
}

fn code(answer: &(u16, Value)) -> &str {
    answer.1["code"].as_str().unwrap_or("ok")
}

/// Lệnh đặt của một khách vãng lai mua một `variant` với tổng đã thấy `total`.
async fn checkout(store: &Store, variant: &str, key: &str, total: i64, codes: &[&str]) -> Command {
    let cart = store.guest_cart(&[(variant, 1)]).await;
    let mut order = store.order(key, total);
    merge(&mut order, typed(codes));
    order["cart_key"] = json!(cart);
    ("", "POST", "/orders/checkout".to_owned(), Some(order))
}

/// Mã dùng một lần, sáu người cùng đặt: đúng một người được. Người khác bị từ chối trọn vẹn: không đơn, không lượt, giỏ còn nguyên.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ma_dung_mot_lan_sau_nguoi_tranh() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        for round in 0..3 {
            let code_text = format!("TRANH{round}");
            store.runs_with_code(&code_text, json!({}), json!({"max_uses": 1})).await;
            let mut commands = Vec::new();
            for buyer in 0..6 {
                commands.push(
                    checkout(&store, &pan, &format!("{round}-{buyer}"), 120_000, &[&code_text])
                        .await,
                );
            }
            let answers = at_once(&store, commands).await;
            let won = answers.iter().filter(|one| one.0 == 200).count();
            assert_eq!(won, 1, "{answers:?}");
            for lost in answers.iter().filter(|one| one.0 != 200) {
                assert!(
                    ["promotions.offer_changed", "promotions.code_not_usable"]
                        .contains(&code(lost)),
                    "{lost:?}"
                );
            }
        }
        assert_eq!(audit(&store).await, 3);
    })
    .await
    .unwrap();
}

/// Chương trình tự áp dụng còn ba lượt, mười người cùng đặt đúng giá đã thấy: ba người được, người khác được báo là giá đã đổi.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn luot_cuoi_cua_chuong_trinh() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({"max_uses": 3})).await;
        let mut commands = Vec::new();
        for buyer in 0..10 {
            commands.push(checkout(&store, &pan, &format!("k{buyer}"), 120_000, &[]).await);
        }
        let answers = at_once(&store, commands).await;
        assert_eq!(answers.iter().filter(|one| one.0 == 200).count(), 3, "{answers:?}");
        assert_eq!(counted(&store, &program).await, (3, 30_000));
        assert_eq!(audit(&store).await, 3);
    })
    .await
    .unwrap();
}

/// Ngân sách: mười đơn, mỗi đơn 10.000, quỹ 45.000 → bốn đơn. Không bao giờ vượt quỹ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dong_cuoi_cua_ngan_sach() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({"budget_minor": 45_000})).await;
        let mut commands = Vec::new();
        for buyer in 0..10 {
            commands.push(checkout(&store, &pan, &format!("k{buyer}"), 120_000, &[]).await);
        }
        let answers = at_once(&store, commands).await;
        assert_eq!(answers.iter().filter(|one| one.0 == 200).count(), 4, "{answers:?}");
        assert_eq!(counted(&store, &program).await, (4, 40_000));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Một người bấm đặt nhiều lần cùng lúc bằng các khoá khác nhau: giới hạn mỗi người vẫn đúng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mot_nguoi_nhieu_don_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({"max_uses_per_buyer": 1})).await;
        let root = root(&store).as_uuid();
        // Đơn nhân viên nhập cho cùng một khách: không vướng chung một giỏ như người mua.
        let customer = json!({"org_id": root, "name": "Ada Example", "email": "ada@example.com"});
        let customer = id(&ok(&store, "boss", "POST", "/customers", Some(customer)).await);
        let commands = (0..6).map(|n| {
            let body = json!({"key": format!("k{n}"), "org_id": root, "customer_id": customer, "phone": "0912345678",
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": store.pickup,
                "lines": [{"variant_id": pan, "quantity": 1}], "payment_method": "cod", "expected_total_minor": 90_000});
            ("boss", "POST", "/orders".to_owned(), Some(body))
        });
        let answers = at_once(&store, commands.collect()).await;
        assert_eq!(answers.iter().filter(|one| one.0 < 300).count(), 1, "{answers:?}");
        assert_eq!(counted(&store, &program).await, (1, 10_000));
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Cùng một lần đặt gửi sáu lần cùng lúc (bấm đúp, mạng gửi lại): một đơn, một lượt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_khoa_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        let (program, _) =
            store.runs_with_code("MOT", json!({"max_uses": 9}), json!({"max_uses": 9})).await;
        for round in 0..3 {
            let command = checkout(&store, &pan, &format!("k{round}"), 120_000, &["MOT"]).await;
            let answers = at_once(&store, vec![command; 6]).await;
            assert!(answers.iter().all(|one| one.0 == 200), "{answers:?}");
        }
        assert_eq!(counted(&store, &program).await, (3, 30_000));
        assert_eq!(audit(&store).await, 3);
    })
    .await
    .unwrap();
}

/// Đặt, huỷ, sửa mã, dừng và bật chương trình, tất cả cùng lúc: không khoá vòng tròn, sổ vẫn khớp từng lượt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moi_lenh_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        settle_in(&store, root(&store).as_uuid(), json!({"max_codes": 2})).await;
        let (first, _) = store.runs_with_code("MOT", json!({"max_uses": 6}), json!({})).await;
        let (_, second) = store.runs_with_code("HAI", json!({"title": "Bớt 5.000", "benefit": {"kind": "amount", "percent": null, "amount_minor": 5_000}}), json!({})).await;
        let mut old = Vec::new();
        for _ in 0..3 {
            old.push(store.guest_buys(&[(&pan, 1)], typed(&["HAI", "MOT"])).await);
        }
        let mut commands = Vec::new();
        for buyer in 0..6 {
            // Hai mã gõ theo hai thứ tự khác nhau: khoá vẫn theo ID.
            let codes = if buyer % 2 == 0 { ["MOT", "HAI"] } else { ["HAI", "MOT"] };
            commands.push(checkout(&store, &pan, &format!("k{buyer}"), 115_000, &codes).await);
        }
        for order in &old {
            commands.push(("boss", "POST", format!("/orders/{}/cancel", id(order)), Some(json!({"reason": "buyer_asked"}))));
        }
        let terms = json!({"terms": {"max_uses": 50}});
        commands.push(("boss", "PUT", format!("/promotions/codes/{second}"), Some(terms)));
        commands.push(("boss", "POST", format!("/promotions/programs/{first}/pause"), Some(json!({"reason": "mistake"}))));
        commands.push(("boss", "POST", format!("/promotions/programs/{first}/activate"), None));
        let answers = at_once(&store, commands).await;
        assert!(answers.iter().all(|one| [200, 409].contains(&one.0)), "{answers:?}");
        drain(&store).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Cùng một mã thêm hai nơi cùng lúc, cùng một lần sinh hàng loạt gửi sáu lần: một mã, một lần sinh.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn them_ma_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let one = store.runs(json!({"trigger": "code"})).await;
        let two = store.runs(json!({"trigger": "code"})).await;
        let commands = (0..6).map(|n| {
            let program = if n % 2 == 0 { &one } else { &two };
            let body = json!({"program_id": program, "code": "CHUNG", "terms": {}});
            ("boss", "POST", "/promotions/codes".to_owned(), Some(body))
        });
        let answers = at_once(&store, commands.collect()).await;
        assert_eq!(answers.iter().filter(|one| one.0 == 201).count(), 1, "{answers:?}");
        assert!(
            answers
                .iter()
                .filter(|one| one.0 != 201)
                .all(|one| code(one) == "promotions.code_exists")
        );
        let body = json!({"program_id": one, "key": "k", "quantity": 700});
        let command = ("boss", "POST", "/promotions/code-batches".to_owned(), Some(body));
        let answers = at_once(&store, vec![command; 6]).await;
        assert!(
            answers.iter().all(|one| one.1["data"]["id"] == answers[0].1["data"]["id"]),
            "{answers:?}"
        );
        drain(&store).await;
        let report = get(&store, &format!("/promotions/programs/{one}/report")).await;
        assert!([700, 701].contains(&minor(&report, "codes")), "{report}");
    })
    .await
    .unwrap();
}
