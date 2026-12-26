//! Phản ví dụ của lượt xem lại lần ba: giao, huỷ, giữ lại cùng lúc với hàng về; hai khoản hoàn cùng số ở mọi thứ tự.

use std::sync::atomic::Ordering;

use super::plugs::{Fakes, plugged};
use super::review3::{online, paid_by_gateway, pay, refund_told, row};
use super::review4::at_once;
use super::review5_split::{all_holds, moves};
use super::*;
use crate::api::RefundOutcome;

const HALF: i64 = 50_000;

async fn asks(store: &Store, fakes: &Fakes, order: &Value, payment: Uuid, key: &str) -> String {
    fakes.gateway.broken.store(true, Ordering::SeqCst);
    let body = json!({"key": key, "amount_minor": HALF, "payment_id": payment});
    let refund =
        ok(store, "boss", "POST", &format!("/orders/{}/refunds", id(order)), Some(body)).await;
    assert_eq!(refund["status"], "pending");
    id(&refund)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Do {
    One,
    Two,
    Hand,
    Yes,
    No,
}

/// Hai khoản hoàn qua cổng đều đi thật; một dòng ghi tay là của một trong hai. Thứ tự nào, báo lại bao nhiêu lần, sổ cũng phải ghi đúng hai lần 50.000.
async fn two_refunds(numbers: [&'static str; 2], by_hand: &'static str, staff: bool) {
    TestDatabase::run(async |test| {
        use Do::{Hand, No, One, Two, Yes};
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 258_000, 5_000).await;
        let mut plans = Vec::new();
        let all: Vec<Do> = if staff { vec![One, Two, Hand, Yes, No] } else { vec![One, Two, Hand] };
        for a in &all {
            for b in &all {
                for c in &all {
                    for d in &all {
                        for e in [One, Two] {
                            let plan = [*a, *b, *c, *d, e];
                            if plan.contains(&One)
                                && plan.contains(&Two)
                                && plan.contains(&Hand)
                                && plan.windows(2).all(|two| two[0] != two[1])
                                && (!staff || plan.contains(&Yes))
                            {
                                plans.push(plan);
                            }
                        }
                    }
                }
            }
        }
        let mut wrong = Vec::new();
        for (n, plan) in plans.iter().enumerate() {
            if n % 20 == 0 {
                store.clock().advance(Duration::from_hours(2));
            }
            let order = online(&store, &pan).await;
            let (payment, _) = paid_by_gateway(&store, &fakes, &order, &format!("T{n}")).await;
            store.step(&order, "cancel").await;
            let refunds = [
                asks(&store, &fakes, &order, payment, "g1").await,
                asks(&store, &fakes, &order, payment, "g2").await,
            ];
            let uri = format!("/orders/{}/refunds", id(&order));
            let settle = format!("{uri}/{}/settle", refunds[0]);
            let mut log = Vec::new();
            for (at, one) in plan.iter().enumerate() {
                let good = match one {
                    One | Two => {
                        let at = usize::from(*one == Two);
                        refund_told(
                            &store,
                            &refunds[at],
                            RefundOutcome::Refunded { reference: numbers[at].into() },
                        )
                        .await
                        .map_err(|e| e.code().to_owned())
                        .err()
                    }
                    Hand => {
                        let (s, a) = call(
                            &store,
                            "boss",
                            "POST",
                            &uri,
                            Some(pay(&format!("h{at}"), "bank_transfer", HALF, Some(by_hand))),
                        )
                        .await;
                        (!s.is_success()).then(|| a["code"].to_string())
                    }
                    Yes => {
                        let (s, a) = call(
                            &store,
                            "boss",
                            "POST",
                            &settle,
                            Some(json!({"refunded": true, "reference": numbers[0]})),
                        )
                        .await;
                        (!s.is_success()).then(|| a["code"].to_string())
                    }
                    No => {
                        let (s, a) =
                            call(&store, "boss", "POST", &settle, Some(json!({"refunded": false})))
                                .await;
                        (!s.is_success()).then(|| a["code"].to_string())
                    }
                };
                log.push(format!(
                    "{one:?}={}({})",
                    good.unwrap_or("ok".into()),
                    row(&store, &order).await.refunded_minor / 1000
                ));
            }
            let now = row(&store, &order).await;
            if (now.refunded_minor, now.refunding_minor) != (2 * HALF, 0) {
                wrong.push(format!(
                    "{} -> {} chờ {}",
                    log.join(" "),
                    now.refunded_minor,
                    now.refunding_minor
                ));
            }
        }
        audit(&store).await;
        assert!(wrong.is_empty(), "{wrong:#?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_khoan_mot_so() {
    two_refunds(["R1", "R1"], "r1", false).await;
}

#[tokio::test]
async fn hai_khoan_hai_so_tay_khoan_dau() {
    two_refunds(["R1", "R2"], "r1", false).await;
}

#[tokio::test]
async fn hai_khoan_hai_so_tay_khoan_sau() {
    two_refunds(["R1", "R2"], "r2", false).await;
}

#[tokio::test]
async fn hai_khoan_hai_so_co_nguoi_chot() {
    two_refunds(["R1", "R2"], "r1", true).await;
}

#[tokio::test]
async fn hai_khoan_mot_so_co_nguoi_chot() {
    two_refunds(["R1", "R1"], "r1", true).await;
}

/// Người chốt gõ nhầm số (R9), lại ghi tay cùng lần chuyển đó với số đúng (R1); cổng xác nhận R1: một số, một lần.
#[tokio::test]
async fn cong_xac_nhan_so_da_ghi_tay() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let (payment, _) = paid_by_gateway(&store, &fakes, &order, "T").await;
        store.step(&order, "cancel").await;
        let refund = asks(&store, &fakes, &order, payment, "g1").await;
        let uri = format!("/orders/{}/refunds", id(&order));
        ok(
            &store,
            "boss",
            "POST",
            &format!("{uri}/{refund}/settle"),
            Some(json!({"refunded": true, "reference": "R9"})),
        )
        .await;
        ok(&store, "boss", "POST", &uri, Some(pay("h", "bank_transfer", HALF, Some("R1")))).await;
        let told = refund_told(&store, &refund, RefundOutcome::Refunded { reference: "R1".into() })
            .await
            .map_err(|e| e.code().to_owned());
        let now = row(&store, &order).await;
        assert!(told.is_err() || now.refunded_minor == HALF, "hai dòng cùng số R1");
    })
    .await
    .unwrap();
}

async fn backordered(store: &Store, sku: &str, on: bool) -> String {
    let pan = store.goods(sku, 108_000, 1).await;
    if on {
        let uri = format!("/inventory/warehouses/{}/stock/{pan}/settings", store.house);
        ok(store, "boss", "PUT", &uri, Some(json!({"allow_backorder": true}))).await;
    }
    pan
}

/// Mọi lệnh cùng lúc với hàng về; rồi job; rồi đi tới cùng (giao, quay về, trả hàng, hay huỷ). Hàng trong kho = 5 − số đang ở chỗ người mua. `short`: đơn bắt đầu ở trạng thái thiếu.
async fn storm(short: bool, picks: &'static [&'static [&'static str]], rounds: usize) {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let inventory = store.api::<dyn Inventory>().unwrap();
        let mut wrong: Vec<String> = Vec::new();
        for round in 0..rounds {
            store.clock().advance(Duration::from_mins(10));
            if round % 5 == 0 { drain(&store).await; }
            let pan = backordered(&store, &format!("C{round}"), !short).await;
            let bank = round % 3 == 0;
            let change = if bank { json!({"payment_method": "bank_transfer"}) } else { json!({}) };
            if !short { moves(&store, "boss", &store.house, "issue", &pan, 1).await; }
            let (order, _) = store.guest_buys(&[(&pan, 1)], change).await;
            if bank { store.pays(&order, 138_000).await; }
            store.step(&order, "confirm").await;
            if short {
                inventory.release(&store.default_tenant(), Actor::system(), HoldKey::new("orders", &format!("{}:1", id(&order)))).await.unwrap();
                moves(&store, "boss", &store.house, "issue", &pan, 1).await;
                let _ = call(&store, "boss", "POST", &format!("/orders/{}/ship", id(&order)), Some(json!({}))).await;
                assert_eq!(row(&store, &order).await.stock, "short");
            }
            let uri = |what: &str| format!("/orders/{}/{what}", id(&order));
            let receipt = json!({"warehouse_id": store.house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": pan, "quantity": 5}]});
            let mut commands = Vec::new();
            for what in picks[round % picks.len()] {
                commands.push(match *what {
                    "receipt" => ("boss", "POST", "/inventory/movements".to_owned(), Some(receipt.clone())),
                    "cancel" => ("boss", "POST", uri("cancel"), Some(json!({"reason": "other"}))),
                    "lower" => ("boss", "POST", uri("lower-price"), Some(json!({"discount": {"amount_minor": 1_000, "label": "x"}}))),
                    "pay" => ("boss", "POST", uri("payments"), Some(pay("p", "bank_transfer", 1_000, Some("P")))),
                    other => ("boss", "POST", uri(other), Some(json!({}))),
                });
            }
            let len = commands.len();
            commands.rotate_left(round % len);
            let answers = at_once(&store, commands).await;
            let codes: Vec<_> = answers.iter().map(|(s, a)| format!("{s} {}", a["code"].as_str().unwrap_or(""))).collect();
            let now = row(&store, &order).await;
            let first = format!("{} {} {:?}", now.status, now.stock, all_holds(&store, &store.default_tenant(), &order).await);
            if round % 2 == 0 {
                // Lượt đối soát chạy đúng lúc người ta bấm tiếp.
                store.clock().advance(Duration::from_mins(16));
                let (jobs, clock) = (store.clone(), store.clock().clone());
                let job = tokio::spawn(async move { clock.run(drain(&jobs)).await });
                tokio::time::sleep(std::time::Duration::from_millis((round % 11 * 3) as u64)).await;
                let what = ["ship", "cancel", "hold-goods", "prepare"];
                let commands = (0..3).map(|n| {
                    let what = what[(round / 2 + n) % 4];
                    ("boss", "POST", uri(what), Some(if what == "cancel" { json!({"reason": "other"}) } else { json!({}) }))
                }).collect();
                at_once(&store, commands).await;
                job.await.unwrap();
            }
            // Đi tới cùng.
            let mut out = 0;
            let mut now = row(&store, &order).await;
            if ["confirmed", "preparing"].contains(&now.status.as_str()) {
                if now.stock == "short" { let _ = call(&store, "boss", "POST", &uri("hold-goods"), None).await; }
                if round % 4 < 2 { let _ = call(&store, "boss", "POST", &uri("ship"), Some(json!({}))).await; }
                else { let _ = call(&store, "boss", "POST", &uri("cancel"), Some(json!({"reason": "other"}))).await; }
                now = row(&store, &order).await;
            }
            let mut back = "";
            if now.status == "shipped" {
                match round % 3 {
                    0 => out = 1,
                    1 => { back = "undeliver"; store.step(&order, "undeliver").await; }
                    _ => {
                        back = "return";
                        store.step(&order, "deliver").await;
                        let part = store.seen(&order).await["lines"][0]["parts"][0]["id"].clone();
                        let ask = json!({"order_id": id(&order), "key": "1", "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
                        let one = ok(&store, "boss", "POST", "/orders/returns", Some(ask)).await;
                        ok(&store, "boss", "POST", &format!("/orders/returns/{}/receive", id(&one)), Some(json!({}))).await;
                    }
                }
            }
            for _ in 0..2 { pass(&store, Duration::from_mins(20)).await; }
            let end = row(&store, &order).await;
            let stock = store.stock_of(&pan).await;
            let got = answers.iter().zip(0..).any(|((status, _), _)| *status == 201);
            assert!(got, "{codes:?}");
            let done = ["shipped", "delivered", "cancelled"].contains(&end.status.as_str()) && !end.stock.starts_with("to_");
            // Tiền: đơn huỷ thì nợ đúng số đã nhận.
            let owed = crate::balance::of(&end).unwrap().refundable;
            let money = end.status != "cancelled" || owed == end.paid_minor;
            if stock != (5 - out, 0, 5 - out) || !done || !money {
                wrong.push(format!("lần {round}: {codes:?}; ngay sau {first}; {back}; cuối {} {} kho {stock:?} {:?}", end.status, end.stock, all_holds(&store, &store.default_tenant(), &order).await));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đơn đặt trước đang giữ: giao, giao, huỷ, giảm giá, trả tiền, chuẩn bị, hàng về.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bao_don_dat_truoc() {
    storm(
        false,
        &[
            &["ship", "receipt", "ship"],
            &["ship", "receipt", "ship", "cancel"],
            &["ship", "receipt", "ship", "cancel", "ship", "lower"],
            &["ship", "receipt", "ship", "prepare", "pay"],
            &["ship", "cancel", "receipt"],
        ],
        120,
    )
    .await;
}

/// Đơn đang thiếu: thêm "giữ lại".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bao_don_thieu() {
    storm(
        true,
        &[
            &["ship", "receipt", "ship", "hold-goods"],
            &["ship", "receipt", "hold-goods", "cancel"],
            &["ship", "ship", "receipt", "hold-goods", "hold-goods", "ship"],
            &["hold-goods", "receipt", "ship", "cancel", "lower"],
            &["ship", "receipt", "ship", "ship"],
        ],
        150,
    )
    .await;
}

macro_rules! force {
    ($store:expr, $order:expr, $($column:ident = $value:expr),+ $(,)?) => {{
        let tenant = $store.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let update = write.update::<Order>().filter(Order::ID.eq(uuid(&id($order))));
        let update = update$(.set(Order::$column, $value))+;
        assert_eq!(update.exec().await.unwrap(), 1);
        write.commit().await.unwrap();
    }};
}

/// Dựng đúng khe giữa hai nửa của lệnh giao: kho ĐÃ trừ, đơn bị lệnh kia lùi về `state`. Rồi người ta làm `then`.
#[tokio::test]
async fn khe_giua_hai_nua() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let inventory = store.api::<dyn Inventory>().unwrap();
        let mut wrong = Vec::new();
        for (n, (state, then)) in [("to_keep", "cancel"), ("held", "cancel"), ("short", "cancel"), ("to_keep", "job"), ("held", "ship"), ("short", "ship"), ("short", "hold-goods"), ("to_keep", "lower"), ("held", "renew")].into_iter().enumerate() {
            if n % 3 == 0 { store.clock().advance(Duration::from_hours(2)); drain(&store).await; }
            let pan = store.goods(&format!("C{n}"), 108_000, 5).await;
            let (order, _) = store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
            store.pays(&order, 138_000).await;
            store.step(&order, "confirm").await;
            inventory.commit(&store.default_tenant(), Actor::system(), HoldKey::new("orders", &format!("{}:1", id(&order)))).await.unwrap();
            force!(store, &order, STOCK = state.to_owned(), STOCK_AT = Timestamp::now());
            let uri = |what: &str| format!("/orders/{}/{what}", id(&order));
            match then {
                "cancel" => {
                    for _ in 0..2 { ok(&store, "boss", "POST", &uri("cancel"), Some(json!({"reason": "other"}))).await; }
                    let late = call(&store, "boss", "POST", &uri("ship"), Some(json!({}))).await;
                    assert_eq!(late.0.as_u16(), 409);
                    ok(&store, "boss", "POST", &uri("refunds"), Some(pay("r", "cod", 138_000, None))).await;
                }
                "ship" => { let _ = call(&store, "boss", "POST", &uri("ship"), Some(json!({}))).await; }
                "hold-goods" => { ok(&store, "boss", "POST", &uri("hold-goods"), None).await; let _ = call(&store, "boss", "POST", &uri("ship"), Some(json!({}))).await; }
                "lower" => { let body = json!({"discount": {"percent": "100", "label": "x"}, "shipping_fee_minor": 0}); let lowered = call(&store, "boss", "POST", &uri("lower-price"), Some(body)).await.0;
 assert!(lowered.is_success(), "{lowered}"); }
                "renew" => { pass(&store, Duration::from_days(9)).await; pass(&store, Duration::from_hours(23)).await; }
                _ => {}
            }
            for _ in 0..3 { pass(&store, Duration::from_mins(20)).await; }
            let now = row(&store, &order).await;
            let stock = store.stock_of(&pan).await;
            let wanted = if then == "cancel" { (5, 0, 5) } else { (4, 0, 4) };
            if stock != wanted { wrong.push(format!("{state}/{then}")); }
            if now.status == "shipped" {
                store.step(&order, "undeliver").await;
                pass(&store, Duration::from_mins(20)).await;
                if store.stock_of(&pan).await != (5, 0, 5) { wrong.push(format!("{state}/{then}/quay về {:?}", store.stock_of(&pan).await)); }
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
        audit(&store).await;
    })
    .await
    .unwrap();
}
