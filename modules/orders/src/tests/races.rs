//! Ghi đồng thời thật trên cả hai database: nhiều lệnh chạy cùng lúc trên nhiều luồng, rồi [`audit`] soát lại từng đồng và từng món.

use autoxide_kernel::currency::Currency;

use super::plugs::plugged;
use super::*;
use crate::api::{Orders, PaymentOutcome, PaymentResult};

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

fn post(uri: impl Into<String>, body: Value) -> Command {
    ("boss", "POST", uri.into(), Some(body))
}

/// Món cuối cùng, sáu người cùng đặt: một người được, kho không âm, người khác còn nguyên giỏ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mon_cuoi_cung() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 0).await;
        for round in 1..=3 {
            store.receive(&pan, 1).await;
            let mut commands = Vec::new();
            let mut carts = Vec::new();
            for buyer in 0..6 {
                let cart = store.guest_cart(&[(&pan, 1)]).await;
                let mut order = store.order(&format!("{round}-{buyer}"), 138_000);
                order["cart_key"] = json!(cart);
                commands.push(("", "POST", "/orders/checkout".to_owned(), Some(order)));
                carts.push(cart);
            }
            let answers = at_once(&store, commands).await;
            let won = answers.iter().filter(|one| one.0 == 200).count();
            assert_eq!(won, 1, "{answers:?}");
            for (answer, cart) in answers.iter().zip(&carts) {
                let body = Some(json!({"cart_key": cart}));
                let cart = ok(&store, "", "POST", "/orders/cart/view", body).await;
                let left = cart["lines"].as_array().unwrap().len();
                if answer.0 == 200 {
                    assert_eq!(left, 0);
                } else {
                    assert_eq!((code(answer), left), ("orders.not_enough_stock", 1));
                }
            }
            assert_eq!(store.stock_of(&pan).await, (round, round, 0));
        }
        assert_eq!(audit(&store).await, 3);
    })
    .await
    .unwrap();
}

/// Cùng một khoá gửi nhiều lần cùng lúc (bấm đúp, mạng gửi lại): một đơn, một lần giữ, cùng một câu trả lời.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_khoa_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 50).await;
        for round in 0..4 {
            let cart = store.guest_cart(&[(&pan, 2)]).await;
            let mut order = store.order(&format!("k{round}"), 246_000);
            order["cart_key"] = json!(cart);
            let command = || ("", "POST", "/orders/checkout".to_owned(), Some(order.clone()));
            let answers = at_once(&store, (0..6).map(|_| command()).collect()).await;
            for answer in &answers {
                assert_eq!(answer.0, 200, "{answers:?}");
                assert_eq!(answer.1["data"]["order"]["id"], answers[0].1["data"]["order"]["id"]);
                assert_eq!(answer.1["data"]["access_key"], answers[0].1["data"]["access_key"]);
            }
        }
        assert_eq!(audit(&store).await, 4);
        assert_eq!(store.stock_of(&pan).await, (50, 8, 42));
    })
    .await
    .unwrap();
}

/// Nhiều đơn khác nhau cùng lúc: số đơn liền mạch, không trùng, không thủng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn so_don_lien_mach() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 50).await;
        let mut commands = Vec::new();
        for buyer in 0..12 {
            let cart = store.guest_cart(&[(&pan, 1)]).await;
            let mut order = store.order(&format!("k{buyer}"), 138_000);
            order["cart_key"] = json!(cart);
            commands.push(("", "POST", "/orders/checkout".to_owned(), Some(order)));
        }
        let answers = at_once(&store, commands).await;
        let mut numbers: Vec<String> =
            answers.iter().map(|one| text(&one.1["data"]["order"]["number"])).collect();
        numbers.sort();
        let expected: Vec<String> = (1..=12).map(|n| format!("DH261220-{n:04}")).collect();
        assert_eq!(numbers, expected);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Người mua huỷ đúng lúc cửa hàng xác nhận rồi chuẩn bị: kết cục nào cũng nhất quán, hàng của đơn huỷ luôn được nhả.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn huy_song_song_voi_xac_nhan() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 50).await;
        for _ in 0..8 {
            let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
            let uri = format!("/orders/{}", id(&order));
            let mine = format!("/orders/me/{}/cancel", id(&order));
            let why = json!({"reason": "changed_mind"});
            let commands = vec![
                post(format!("{uri}/confirm"), json!({})),
                ("lan", "POST", mine.clone(), Some(why.clone())),
                post(format!("{uri}/prepare"), json!({})),
                ("lan", "POST", mine, Some(why)),
                post(format!("{uri}/ship"), json!({})),
            ];
            let answers = at_once(&store, commands).await;
            drain(&store).await;
            let seen = store.seen(&order).await;
            let cancelled = answers[1].0 == 200 || answers[3].0 == 200;
            assert_eq!(seen["status"] == "cancelled", cancelled, "{answers:?} {seen}");
            if cancelled {
                assert_eq!(seen["stock"], "released", "{answers:?}");
            }
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Nhiều nhân viên cùng bấm giao: hàng ra kho đúng một lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn giao_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 20).await;
        for round in 1..=4 {
            let (order, _) = store.guest_buys(&[(&pan, 2)], json!({})).await;
            store.step(&order, "confirm").await;
            let uri = format!("/orders/{}/ship", id(&order));
            let commands = (0..5).map(|n| post(uri.clone(), json!({"carrier": format!("Xe {n}")})));
            for answer in at_once(&store, commands.collect()).await {
                assert!(answer.0 == 200 || code(&answer) == "orders.being_shipped", "{answer:?}");
            }
            assert_eq!(store.seen(&order).await["status"], "shipped");
            assert_eq!(store.stock_of(&pan).await, (20 - 2 * round, 0, 20 - 2 * round));
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Tiền tới đúng lúc đơn hết hạn: hoặc đơn sống và giữ hàng, hoặc đơn huỷ và nợ lại đúng số tiền; không bao giờ mất tiền hay kẹt hàng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn het_han_song_song_voi_tra_tien() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let store = Arc::new(store);
        let pan = store.goods("CHAO", 108_000, 50).await;
        let change = json!({"payment_method": "fakepay", "shipping_method": "nhanh"});
        for round in 0..6 {
            let order = store.buys("lan", &[(&pan, 1)], change.clone()).await;
            let uri = format!("/orders/me/{}/pay", id(&order));
            ok(&store, "lan", "POST", &uri, Some(json!({}))).await;
            let (payment, amount) = *fakes.gateway.started.lock().unwrap().last().unwrap();
            store.clock().advance(Duration::from_hours(24) + Duration::from_mins(2));
            let clock = store.clock().clone();
            let pay = {
                let store = store.clone();
                async move {
                    let orders = store.api::<dyn Orders>().unwrap();
                    let outcome =
                        PaymentOutcome::Paid { amount_minor: amount, currency: Currency::VND };
                    let reference = format!("T{round}");
                    let result = PaymentResult::new(payment, &reference, outcome);
                    orders
                        .payment_result(&store.default_tenant(), "fakepay", result)
                        .await
                        .unwrap();
                }
            };
            let expire = {
                let store = store.clone();
                async move { store.run_jobs().await.unwrap() }
            };
            let (one, two) = (clock.clone(), clock);
            let first = tokio::spawn(async move { one.run(pay).await });
            let second = tokio::spawn(async move { two.run(expire).await });
            first.await.unwrap();
            second.await.unwrap();
            drain(&store).await;
            let seen = store.seen(&order).await;
            let money = (
                minor(&seen["amounts"], "paid_minor"),
                minor(&seen["amounts"], "refund_due_minor"),
            );
            match seen["status"].as_str().unwrap() {
                "pending" => assert_eq!((money, &seen["stock"]), ((115_000, 0), &json!("held"))),
                "cancelled" => {
                    assert_eq!((money, &seen["stock"]), ((115_000, 115_000), &json!("released")));
                }
                other => panic!("{other}"),
            }
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Ghi cùng một khoản tiền, hoàn cùng một khoản, xin trả cùng một món nhiều lần cùng lúc: mỗi thứ một lần, không quá.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tien_va_hang_tra_khong_ghi_hai_lan() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 50).await;
        let order = store.buys("lan", &[(&pan, 3)], json!({"payment_method": "bank_transfer"})).await;
        let uri = format!("/orders/{}", id(&order));
        let pay = |key: &str| {
            let body = json!({"key": key, "method": "bank_transfer", "amount_minor": 200_000, "reference": "GD1"});
            post(format!("{uri}/payments"), body)
        };
        for answer in at_once(&store, vec![pay("a"), pay("b"), pay("a"), pay("c")]).await {
            assert_eq!(answer.0, 200, "{answer:?}");
        }
        assert_eq!(minor(&store.seen(&order).await["amounts"], "paid_minor"), 200_000);
        // Bốn khoản khác nhau, mỗi khoản đúng bằng số còn nợ: chỉ một khoản vào.
        let rest = |n: i32| {
            let body = json!({"key": format!("r{n}"), "method": "bank_transfer", "amount_minor": 154_000, "reference": format!("R{n}")});
            post(format!("{uri}/payments"), body)
        };
        let answers = at_once(&store, (0..4).map(rest).collect()).await;
        assert_eq!(answers.iter().filter(|one| one.0 == 200).count(), 1, "{answers:?}");
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let part = store.seen(&order).await["lines"][0]["parts"][0]["id"].clone();
        // Có ba cái, sáu lệnh mỗi lệnh xin trả hai cái: chỉ một lệnh được.
        let ask = |n: i32| {
            let lines = json!([{"part_id": part, "quantity": 2}]);
            post("/orders/returns", json!({"order_id": id(&order), "key": format!("t{n}"), "reason": "damaged", "lines": lines}))
        };
        let answers = at_once(&store, (0..6).map(ask).collect()).await;
        let won: Vec<_> = answers.iter().filter(|one| one.0 == 200).collect();
        assert_eq!(won.len(), 1, "{answers:?}");
        let receive = format!("/orders/returns/{}/receive", id(&won[0].1["data"]));
        for answer in at_once(&store, (0..4).map(|_| post(receive.clone(), json!({}))).collect()).await {
            assert_eq!(answer.0, 200, "{answer:?}");
        }
        drain(&store).await;
        assert_eq!(store.stock_of(&pan).await, (49, 0, 49));
        // 216.000 phải hoàn: năm lệnh, mỗi lệnh 100.000 → đúng hai lệnh được.
        let back = |n: i32| {
            let body = json!({"key": format!("h{n}"), "method": "cod", "amount_minor": 100_000});
            post(format!("{uri}/refunds"), body)
        };
        let answers = at_once(&store, (0..5).map(back).collect()).await;
        assert_eq!(answers.iter().filter(|one| one.0 == 200).count(), 2, "{answers:?}");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Giỏ: thêm cùng một món nhiều lần cùng lúc không mất lần nào; gộp nhiều lần cùng lúc chỉ cộng một lần; giỏ đầu tiên không bị tạo hai lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gio_ghi_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 50).await;
        let add = json!({"variant_id": pan, "quantity": 1, "add": true});
        let command = || ("lan", "POST", "/orders/cart/lines".to_owned(), Some(add.clone()));
        for answer in at_once(&store, (0..8).map(|_| command()).collect()).await {
            assert_eq!(answer.0, 200, "{answer:?}");
        }
        let guest = store.guest_cart(&[(&pan, 5)]).await;
        let merge = json!({"cart_key": guest});
        let command = || ("lan", "POST", "/orders/cart/merge".to_owned(), Some(merge.clone()));
        for answer in at_once(&store, (0..5).map(|_| command()).collect()).await {
            assert_eq!(answer.0, 200, "{answer:?}");
        }
        let cart = ok(&store, "lan", "POST", "/orders/cart/view", Some(json!({}))).await;
        assert_eq!(
            (cart["lines"].as_array().unwrap().len(), minor(&cart["lines"][0], "quantity")),
            (1, 13)
        );
        let read = store.default_tenant();
        let carts = read.db().read_latest().find::<crate::entity::Cart>().count().await.unwrap();
        assert_eq!(carts, 1);
    })
    .await
    .unwrap();
}

/// Hai người sửa cùng một phiên bản: một người được, người kia nhận 412.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn if_match_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 50).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let version = text(&store.seen(&order).await["version"]);
        let uri = format!("/orders/{}/lower-price", id(&order));
        let mut tasks = Vec::new();
        for _ in 0..5 {
            let (store, uri, version) = (store.clone(), uri.clone(), version.clone());
            let clock = store.clock().clone();
            let body = json!({"discount": {"amount_minor": 1_000, "label": "Bớt"}});
            tasks.push(tokio::spawn(async move {
                clock.run(call_at(&store, "boss", "POST", &uri, &version, Some(body))).await
            }));
        }
        let mut codes = Vec::new();
        for task in tasks {
            codes.push(task.await.unwrap().0.as_u16());
        }
        codes.sort_unstable();
        assert_eq!(codes, [200, 412, 412, 412, 412]);
        assert_eq!(minor(&store.seen(&order).await["amounts"], "total_minor"), 137_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}
