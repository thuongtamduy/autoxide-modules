//! Chuỗi lệnh ngẫu nhiên, chạy từng lệnh hay nhiều lệnh cùng lúc, trên đơn tiền mặt / chuyển khoản / qua cổng, đi qua năm mới. Sau mỗi vòng soát mọi bất biến; cuối cùng mọi đơn phải kết thúc được.

use std::sync::atomic::Ordering;

use autoxide_kernel::currency::Currency;

use super::plugs::{Fakes, plugged};
use super::totals::Dice;
use super::*;
use crate::api::{Orders, PaymentOutcome, PaymentResult, RefundOutcome};
use crate::entity::ReturnLine;

type Row = (Order, Vec<Part>, Vec<Payment>, Vec<Return>);

async fn all(store: &Store) -> Vec<Row> {
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    let mut found = Vec::new();
    for order in read.find::<Order>().order_asc(Order::ID).all().await.unwrap() {
        let parts = read
            .find::<Part>()
            .filter(Part::ORDER_ID.eq(order.id))
            .order_asc(Part::POSITION)
            .all()
            .await
            .unwrap();
        let payments = read
            .find::<Payment>()
            .filter(Payment::ORDER_ID.eq(order.id))
            .order_asc(Payment::ID)
            .all()
            .await
            .unwrap();
        let returns = read
            .find::<Return>()
            .filter(Return::ORDER_ID.eq(order.id))
            .order_asc(Return::ID)
            .all()
            .await
            .unwrap();
        found.push((order, parts, payments, returns));
    }
    found
}

enum Act {
    Http(&'static str, String, Option<Value>),
    Paid(Uuid, String, Option<i64>),
    Refund(Uuid, RefundOutcome),
    Deliver(Uuid, Option<Timestamp>),
    Jobs,
}

fn choose(dice: &mut Dice, row: &Row, now: Timestamp) -> Act {
    let (order, parts, payments, returns) = row;
    let uri = |what: &str| format!("/orders/{}/{what}", order.id);
    let key = |dice: &mut Dice| format!("k{}", dice.roll(6));
    let mut face = dice.roll(26);
    // Một nửa số lần đi đúng bước kế tiếp, để đơn tới được chỗ giao, trả hàng, hoàn tiền.
    if dice.roll(2) == 0 {
        let owed =
            if order.status == "cancelled" { 0 } else { order.total_minor - order.returned_minor };
        let left = order.paid_minor - order.refunded_minor - owed;
        let prepaid = order.payment_method != "cod";
        let open_return =
            returns.iter().any(|one| ["requested", "approved"].contains(&one.status.as_str()));
        face = match order.status.as_str() {
            _ if left > 0 => 16,
            _ if order.stock == "short" => 11,
            "pending" | "confirmed" | "preparing" if prepaid && left < 0 => {
                if order.payment_method == "fakepay" { 18 } else { 14 }
            }
            "pending" => 0,
            "confirmed" | "preparing" => 3,
            "shipped" => 5,
            "delivered" | "completed" if open_return => 23,
            "delivered" | "completed" if left < 0 && dice.roll(2) == 0 => 14,
            "delivered" | "completed" => 21,
            _ => face,
        };
    }
    match face {
        0 | 1 => Act::Http("boss", uri("confirm"), None),
        2 => Act::Http("boss", uri("prepare"), None),
        3 | 4 => Act::Http("boss", uri("ship"), Some(json!({}))),
        5 | 6 => {
            let when = now - Duration::from_mins(dice.roll(60 * 40));
            let body = if dice.roll(3) == 0 { json!({}) } else { json!({"delivered_at": when}) };
            if dice.roll(3) == 0 {
                Act::Deliver(order.id, Some(when))
            } else {
                Act::Http("boss", uri("deliver"), Some(body))
            }
        }
        7 => Act::Http("boss", uri("complete"), None),
        8 if dice.roll(3) == 0 => {
            Act::Http("boss", uri("cancel"), Some(json!({"reason": "other"})))
        }
        9 if dice.roll(3) == 0 => {
            Act::Http("boss", uri("undeliver"), Some(json!({"restock": dice.roll(2) == 0})))
        }
        10 => Act::Http(
            "boss",
            uri("extend"),
            Some(json!({"until": now + Duration::from_hours(1 + dice.roll(48))})),
        ),
        11 => Act::Http("boss", uri("hold-goods"), None),
        12 | 13 => {
            let body = match dice.roll(5) {
                0 => json!({"discount": {"percent": "100", "label": "x"}, "shipping_fee_minor": 0}),
                1 => json!({"shipping_fee_minor": 0}),
                2 => {
                    json!({"discount": {"amount_minor": (order.total_minor - order.paid_minor).max(1), "label": "x"}})
                }
                _ => json!({"discount": {"amount_minor": 1 + dice.roll(30_000), "label": "x"}}),
            };
            Act::Http("boss", uri("lower-price"), Some(body))
        }
        14 | 15 => {
            let left = (order.total_minor - order.paid_minor).max(1);
            let amount = if dice.roll(2) == 0 { left } else { 1 + dice.roll(left) };
            let (method, reference) = if dice.roll(2) == 0 {
                ("cod", None)
            } else {
                ("bank_transfer", Some(format!("FT{}", dice.roll(6))))
            };
            Act::Http(
                "boss",
                uri("payments"),
                Some(
                    json!({"key": key(dice), "method": method, "amount_minor": amount, "reference": reference}),
                ),
            )
        }
        16 | 17 => {
            let left = (order.paid_minor - order.refunded_minor).max(1);
            let amount = if dice.roll(2) == 0 { left } else { 1 + dice.roll(left) };
            let online: Vec<_> = payments
                .iter()
                .filter(|one| one.kind == "payment" && one.method == "fakepay")
                .collect();
            let mut body = json!({"key": key(dice), "amount_minor": amount});
            if let (Some(one), true) = (online.first(), dice.roll(2) == 0) {
                body["payment_id"] = json!(one.id);
            } else {
                body["method"] = json!("cod");
            }
            Act::Http("boss", uri("refunds"), Some(body))
        }
        18 | 19 => {
            let pending: Vec<_> = payments
                .iter()
                .filter(|one| one.kind == "payment" && one.method == "fakepay")
                .collect();
            if pending.is_empty() {
                return Act::Http("lan", format!("/orders/me/{}/pay", order.id), Some(json!({})));
            }
            let one =
                pending[usize::try_from(dice.roll(i64::try_from(pending.len()).unwrap())).unwrap()];
            let amount = match dice.roll(6) {
                0 => None,
                1 => Some(1 + dice.roll(one.amount_minor)),
                _ => Some(one.amount_minor),
            };
            Act::Paid(one.id, format!("T-{}-{}", one.id, dice.roll(2)), amount)
        }
        20 => {
            let back: Vec<_> = payments
                .iter()
                .filter(|one| one.kind == "refund" && one.method == "fakepay")
                .collect();
            let Some(one) = back.last() else { return Act::Jobs };
            if dice.roll(3) == 0 {
                let body = json!({"refunded": dice.roll(2) == 0, "reference": "R"});
                return Act::Http("boss", uri(&format!("refunds/{}/settle", one.id)), Some(body));
            }
            let outcome = if dice.roll(2) == 0 {
                RefundOutcome::Refused
            } else {
                RefundOutcome::Refunded { reference: "R".into() }
            };
            Act::Refund(one.id, outcome)
        }
        21 | 22 => {
            let part =
                &parts[usize::try_from(dice.roll(i64::try_from(parts.len()).unwrap())).unwrap()];
            let lines = json!([{"part_id": part.id, "quantity": 1 + dice.roll(part.quantity)}]);
            Act::Http(
                "boss",
                "/orders/returns".into(),
                Some(
                    json!({"order_id": order.id, "key": key(dice), "reason": "damaged", "lines": lines}),
                ),
            )
        }
        23 | 24 => {
            let Some(back) = returns.last() else { return Act::Jobs };
            match dice.roll(6) {
                0 => Act::Http(
                    "boss",
                    format!("/orders/returns/{}/approve", back.id),
                    Some(json!({})),
                ),
                1 => Act::Http(
                    "boss",
                    format!("/orders/returns/{}/reject", back.id),
                    Some(json!({"answer": "x"})),
                ),
                _ => Act::Http(
                    "boss",
                    format!("/orders/returns/{}/receive", back.id),
                    Some(json!({"refund_shipping": dice.roll(2) == 0})),
                ),
            }
        }
        25 => {
            // Ghi nhầm: đảo một dòng bất kỳ, kể cả dòng không đảo được.
            let pick = dice.roll(i64::try_from(payments.len().max(1)).unwrap());
            let Some(row) = payments.get(usize::try_from(pick).unwrap()) else {
                return Act::Jobs;
            };
            let what = format!("payments/{}/reverse", row.id);
            Act::Http("boss", uri(&what), Some(json!({"note": "nhầm"})))
        }
        _ => Act::Jobs,
    }
}

async fn run(store: &Store, act: Act) -> String {
    let orders = store.api::<dyn Orders>().unwrap();
    let tenant = store.default_tenant();
    let told = |what: &str, answer: Result<(), autoxide_kernel::error::Error>| match answer {
        Ok(()) => format!("{what} ok"),
        Err(error) => {
            assert!(error.code().starts_with("orders."), "{what}: {error:?}");
            format!("{what} {}", error.code())
        }
    };
    match act {
        Act::Http(who, uri, body) => {
            let said = format!("{uri} {}", body.clone().unwrap_or_default());
            let (status, answer) = call(store, who, "POST", &uri, body).await;
            assert!(status.as_u16() < 500, "{said}: {status} {answer}");
            format!("{said} -> {status} {}", answer["code"].as_str().unwrap_or_default())
        }
        Act::Paid(payment, reference, amount) => {
            let outcome = amount.map_or(PaymentOutcome::Failed, |amount_minor| {
                PaymentOutcome::Paid { amount_minor, currency: Currency::VND }
            });
            let result = PaymentResult::new(payment, &reference, outcome);
            told(
                &format!("gateway {payment} {reference} {amount:?}"),
                orders.payment_result(&tenant, "fakepay", result).await,
            )
        }
        Act::Refund(id, outcome) => told(
            &format!("refund {id} {outcome:?}"),
            orders.refund_result(&tenant, "fakepay", id, outcome).await,
        ),
        Act::Deliver(id, when) => {
            let answer = orders.delivered(&tenant, Actor::system(), id, when).await;
            if let Err(error) = &answer
                && !error.code().starts_with("orders.")
            {
                return format!("delivered {id} {when:?} {}", error.code());
            }
            told(&format!("delivered {id} {when:?}"), answer)
        }
        Act::Jobs => {
            store.run_jobs().await.unwrap();
            "jobs".into()
        }
    }
}

/// Bất biến mà [`audit`] không soát. `agreed`: tổng đơn mới nhất đã thấy khi thuế chốt.
async fn check(
    store: &Store,
    stocked: &BTreeMap<Uuid, i64>,
    settled: &mut BTreeMap<Uuid, (i64, i64, Timestamp)>,
    log: &[String],
) {
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    let mut on_hand = stocked.clone();
    for (order, parts, payments, returns) in all(store).await {
        let tail = || {
            log.iter()
                .filter(|one| {
                    one.contains(&order.id.to_string())
                        || one.contains("jobs")
                        || one.starts_with("==")
                        || payments.iter().any(|row| one.contains(&row.id.to_string()))
                        || returns.iter().any(|row| one.contains(&row.id.to_string()))
                })
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(
            !order.stock.starts_with("to_"),
            "kho còn dở: {} {}\n{}",
            order.status,
            order.stock,
            tail()
        );
        assert_eq!(
            order.tax_final,
            ["delivered", "completed"].contains(&order.status.as_str()),
            "{order:?}\n{}",
            tail()
        );
        if order.tax_final {
            let received = order.delivered_at.unwrap();
            assert_eq!(order.taxed_on, crate::law::today(received));
            assert!(
                received >= order.shipped_at.unwrap()
                    && received <= order.delivery_recorded_at.unwrap()
            );
            for part in &parts {
                let new = order.taxed_on.to_string().starts_with("2027");
                let wanted = match part.sku.as_str() {
                    "B" => "10%",
                    _ if new => "10%",
                    _ => "8%",
                };
                assert_eq!(part.tax_rate, wanted, "{part:?}\n{}", tail());
            }
            let now = (order.total_minor, order.tax_minor, received);
            assert_eq!(
                *settled.entry(order.id).or_insert(now),
                now,
                "đổi sau khi chốt\n{}",
                tail()
            );
        }
        let owed =
            if order.status == "cancelled" { 0 } else { order.total_minor - order.returned_minor };
        let left = order.paid_minor - order.refunded_minor - owed;
        // Đảo một khoản đã thu sau khi hàng đi: sổ nói đúng là còn nợ.
        let corrected = payments.iter().any(|row| row.kind == "reversal");
        assert_eq!(
            order.refund_since.is_some(),
            left > 0 || order.refunding_minor > 0,
            "{order:?}\n{}",
            tail()
        );
        if ["pending", "confirmed", "preparing", "shipped", "delivered", "completed"]
            .contains(&order.status.as_str())
            && order.payment_method != "cod"
            && ["preparing", "shipped", "delivered", "completed"].contains(&order.status.as_str())
        {
            assert!(left >= 0 || corrected, "đơn trả trước đang làm mà còn nợ {left}\n{}", tail());
        }
        // Đóng rồi thì chỉ còn nợ khi hàng trả về sau lúc đóng.
        assert!(
            order.status != "completed" || left >= 0 || corrected,
            "đóng mà còn nợ\n{}",
            tail()
        );
        let undone: Vec<Uuid> = payments
            .iter()
            .filter(|row| row.kind == "reversal")
            .map(|row| row.payment_id.unwrap())
            .collect();
        for source in payments.iter().filter(|row| row.kind == "payment") {
            let back: i64 = payments
                .iter()
                .filter(|row| {
                    row.payment_id == Some(source.id)
                        && row.kind == "refund"
                        && row.status != "failed"
                        && !undone.contains(&row.id)
                })
                .map(|row| row.amount_minor)
                .sum();
            let most = if undone.contains(&source.id) { 0 } else { source.amount_minor };
            assert!(back <= most, "hoàn quá một lần trả\n{}", tail());
        }
        if ["committed", "taken_back"].contains(&order.stock.as_str()) {
            for part in parts.iter().filter(|part| part.kind == "physical") {
                let variant = on_hand.get_mut(&part.variant_id.unwrap()).unwrap();
                if order.stock == "committed" {
                    *variant -= part.quantity;
                }
                for back in returns.iter().filter(|row| row.stock == "taken_back") {
                    let lines = read
                        .find::<ReturnLine>()
                        .filter(ReturnLine::RETURN_ID.eq(back.id))
                        .all()
                        .await
                        .unwrap();
                    *variant += lines
                        .iter()
                        .filter(|line| line.part_id == part.id && line.restock)
                        .map(|line| line.quantity)
                        .sum::<i64>();
                }
            }
        }
        for back in &returns {
            assert!(!back.stock.starts_with("to_"), "hàng trả chưa nhập\n{}", tail());
        }
    }
    for (variant, wanted) in on_hand {
        assert_eq!(
            store.stock_of(&variant.to_string()).await.0,
            wanted,
            "kho lệch\n{}",
            log.join("\n")
        );
    }
}

/// Đi tới cùng: mọi đơn phải đóng hay huỷ được, và không còn nợ ai.
async fn finish(store: &Store, fakes: &Fakes, log: &[String]) {
    for flag in [&fakes.gateway.broken, &fakes.gateway.refuses] {
        flag.store(false, Ordering::SeqCst);
    }
    pass(store, Duration::from_mins(20)).await;
    for (order, ..) in all(store).await {
        let uri = |what: &str| format!("/orders/{}/{what}", order.id);
        let mut said = Vec::new();
        for _ in 0..6 {
            for back in all(store).await.into_iter().find(|row| row.0.id == order.id).unwrap().3 {
                call(
                    store,
                    "boss",
                    "POST",
                    &format!("/orders/returns/{}/reject", back.id),
                    Some(json!({"answer": "x"})),
                )
                .await;
            }
            let now = all(store).await.into_iter().find(|row| row.0.id == order.id).unwrap().0;
            let due = crate::balance::of(&now).unwrap();
            if due.refundable > 0 {
                call(store, "boss", "POST", &uri("refunds"), Some(json!({"key": Uuid::now_v7(), "method": "cod", "amount_minor": due.refundable}))).await;
            }
            if due.due > 0 {
                call(
                    store,
                    "boss",
                    "POST",
                    &uri("payments"),
                    Some(json!({"key": Uuid::now_v7(), "method": "cod", "amount_minor": due.due})),
                )
                .await;
            }
            if now.stock == "short" {
                call(store, "boss", "POST", &uri("hold-goods"), None).await;
            }
            for (what, body) in [
                ("confirm", None),
                ("ship", Some(json!({}))),
                ("deliver", Some(json!({}))),
                ("complete", None),
            ] {
                let (status, answer) = call(store, "boss", "POST", &uri(what), body).await;
                said.push(format!("{what} {status} {}", answer["code"]));
            }
        }
        let (now, _, payments, returns) =
            all(store).await.into_iter().find(|row| row.0.id == order.id).unwrap();
        let due = crate::balance::of(&now).unwrap();
        assert!(
            ["completed", "cancelled"].contains(&now.status.as_str())
                && due.refundable == 0
                && due.due == 0,
            "không đi tới cùng: {now:?}\n{payments:?}\n{returns:?}\n{said:?}\n{}",
            log.iter()
                .filter(|one| one.contains(&order.id.to_string()))
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}

async fn play(test: &TestDatabase, seed: u64, width: usize, lost: bool) {
    let (store, fakes) = plugged(test).await;
    let store = Arc::new(store);
    let (a, b) = (
        store.goods("A", 33_333, 1_000).await,
        store.taxed_goods("B", 54_001, Some("vat.standard"), 1_000).await,
    );
    let stocked = BTreeMap::from([(uuid(&a), 1_000), (uuid(&b), 1_000)]);
    store.clock().set(at("2026-12-29T03:00:00Z"));
    let mut dice = Dice(seed);
    let mut log = vec![format!("== seed {seed}")];
    for n in 0..6 {
        let method = ["cod", "bank_transfer", "fakepay"][n % 3];
        store
            .buys(
                "lan",
                &[(&a, 1 + dice.roll(3)), (&b, 1 + dice.roll(3))],
                json!({"payment_method": method, "shipping_method": "nhanh"}),
            )
            .await;
    }
    let mut settled = BTreeMap::new();
    for _ in 0..12 {
        let rows = all(&store).await;
        let now = store.clock().now();
        fakes.gateway.broken.store(dice.roll(3) == 0, Ordering::SeqCst);
        fakes.gateway.refuses.store(dice.roll(3) == 0, Ordering::SeqCst);
        if width == 1 {
            for _ in 0..12 {
                let rows = all(&store).await;
                let row =
                    &rows[usize::try_from(dice.roll(i64::try_from(rows.len()).unwrap())).unwrap()];
                let act = choose(&mut dice, row, now);
                log.push(run(&store, act).await);
            }
        } else {
            let mut tasks = Vec::new();
            for row in &rows {
                if lost && dice.roll(6) == 0 && row.0.stock == "held" {
                    let key = format!("{}:{}", row.0.id, row.0.hold_attempt);
                    let inventory = store.api::<dyn Inventory>().unwrap();
                    inventory
                        .release(
                            &store.default_tenant(),
                            Actor::system(),
                            HoldKey::new("orders", &key),
                        )
                        .await
                        .unwrap();
                    log.push(format!("lost {key}"));
                }
                for _ in 0..width {
                    let act = choose(&mut dice, row, now);
                    let (store, clock) = (store.clone(), store.clock().clone());
                    tasks.push(tokio::spawn(async move { clock.run(run(&store, act)).await }));
                }
            }
            for task in tasks {
                log.push(task.await.unwrap());
            }
        }
        let time = Duration::from_mins(20 + dice.roll(400));
        log.push(format!("== +{time:?}"));
        pass(&store, time).await;
        check(&store, &stocked, &mut settled, &log).await;
        if !lost {
            audit(&store).await;
        }
    }
    finish(&store, &fakes, &log).await;
    pass(&store, Duration::from_mins(20)).await;
    check(&store, &stocked, &mut settled, &log).await;
    if !lost {
        audit(&store).await;
    }
    store.clock().advance(Duration::from_hours(3));
    pass(&store, Duration::from_hours(1)).await;
    for variant in [&a, &b] {
        assert_eq!(store.stock_of(variant).await.1, 0, "còn giữ thừa\n{}", log.join("\n"));
    }
}

/// Hạt giống đầu tiên và số lượt. Muốn dò sâu thì sửa ở đây rồi chạy tay (20 lượt mất chừng bốn phút).
const SEEDS: std::ops::Range<u64> = 1..3;

async fn seeds(width: usize, lost: bool) {
    for seed in SEEDS {
        let seed = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        TestDatabase::run(async |test| play(test, seed, width, lost).await).await.unwrap();
    }
}

#[tokio::test]
async fn tung_lenh_mot() {
    seeds(1, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_lenh_cung_luc() {
    seeds(3, false).await;
}

/// Thêm: kho đã nhả lần giữ của đơn, như khi quá hạn lúc máy chủ ngừng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_lenh_cung_luc_khi_mat_lan_giu() {
    seeds(3, true).await;
}
