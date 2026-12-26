//! Phản ví dụ của lượt kiểm lại phần sửa: hạn giữ hàng, số giao dịch, khoản hoàn chờ cổng.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use tokio::sync::Semaphore;

use super::plugs::plugged;
use super::review3::{online, paid_by_gateway, pay, refund_told, reports, row};
use super::review4::at_once;
use super::*;
use crate::api::{
    Orders, PaymentOutcome, PaymentRequest, PaymentResult, PaymentStart, Payments, RefundOutcome,
    RefundRequest,
};

/// Cổng mà lần gọi hoàn có thể bị giữ lại ở giữa, như mạng chậm.
struct Slow {
    started: Mutex<Vec<(Uuid, i64)>>,
    /// Mọi khoản cổng ĐÃ trả tiền thật.
    paid_out: Mutex<Vec<Uuid>>,
    down: AtomicBool,
    hold: AtomicBool,
    entered: Semaphore,
    go: Semaphore,
}

#[autoxide_kernel::async_trait]
impl Payments for Slow {
    fn name(&self) -> &'static str {
        "fakepay"
    }
    async fn ready(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
        Ok(true)
    }
    async fn start(
        &self,
        _: &TenantContext,
        request: PaymentRequest<'_>,
    ) -> Result<PaymentStart, Error> {
        self.started.lock().unwrap().push((request.payment_id, request.amount_minor));
        Ok(PaymentStart::at("https://pay.example.com/"))
    }
    async fn refund(
        &self,
        _: &TenantContext,
        request: RefundRequest<'_>,
    ) -> Result<RefundOutcome, Error> {
        if self.down.load(Ordering::SeqCst) {
            return Err(Error::internal("the partner did not answer"));
        }
        if self.hold.swap(false, Ordering::SeqCst) {
            self.entered.add_permits(1);
            self.go.acquire().await.unwrap().forget();
        }
        let mut done = self.paid_out.lock().unwrap();
        if !done.contains(&request.refund_id) {
            done.push(request.refund_id);
        }
        Ok(RefundOutcome::Refunded { reference: format!("R{}", request.refund_id.simple()) })
    }
}

struct SlowModule(Arc<Slow>);

impl Module for SlowModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("fakepay", "A slow gateway, for tests.").depends_on(["orders"])
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.require::<dyn Orders>()?.plug_payments(self.0.clone())
    }
}

async fn slow(test: &TestDatabase) -> (Store, Arc<Slow>) {
    let gateway = Arc::new(Slow {
        started: Mutex::default(),
        paid_out: Mutex::default(),
        down: AtomicBool::new(false),
        hold: AtomicBool::new(false),
        entered: Semaphore::new(0),
        go: Semaphore::new(0),
    });
    let app = people(builder(test).module(SlowModule(gateway.clone()))).build().await.unwrap();
    (stock_up(app).await, gateway)
}

/// Nhân viên ghi "không hoàn được" rồi hoàn tay, trong lúc job đối soát đang đi giữa danh sách khoản chờ nó đã đọc từ trước: job còn NHỜ cổng trả khoản đó.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn job_con_nho_cong_tra_khoan_da_chot_hong() {
    TestDatabase::run(async |test| {
        let (store, gateway) = slow(test).await;
        let store = Arc::new(store);
        let pan = store.goods("CHAO", 108_000, 9).await;
        gateway.down.store(true, Ordering::SeqCst);
        let mut made = Vec::new();
        for n in 0..2 {
            let order = store.buys("lan", &[(&pan, 1)], json!({"payment_method": "fakepay"})).await;
            ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({})))
                .await;
            let (payment, amount) = *gateway.started.lock().unwrap().last().unwrap();
            reports(&store, payment, &format!("T{n}"), amount).await.unwrap();
            store.step(&order, "cancel").await;
            let uri = format!("/orders/{}/refunds", id(&order));
            let body = json!({"key": "1", "amount_minor": amount, "payment_id": payment});
            let refund = ok(&store, "boss", "POST", &uri, Some(body)).await;
            assert_eq!(refund["status"], "pending");
            made.push((order, refund, amount));
        }
        gateway.down.store(false, Ordering::SeqCst);
        gateway.hold.store(true, Ordering::SeqCst);
        store.clock().advance(Duration::from_mins(20));
        let (jobs, clock) = (store.clone(), store.clock().clone());
        let job = tokio::spawn(async move {
            clock
                .run(async {
                    for _ in 0..40 {
                        if jobs.run_jobs().await.unwrap() == 0 {
                            break;
                        }
                    }
                })
                .await;
        });
        // Job đang chờ cổng trả lời khoản thứ nhất.
        gateway.entered.acquire().await.unwrap().forget();
        let (order, refund, amount) = &made[1];
        let uri = format!("/orders/{}/refunds", id(order));
        let settled = ok(
            &store,
            "boss",
            "POST",
            &format!("{uri}/{}/settle", id(refund)),
            Some(json!({"refunded": false})),
        )
        .await;
        assert_eq!(settled["status"], "failed");
        ok(&store, "boss", "POST", &uri, Some(pay("2", "cod", *amount, None))).await;
        gateway.go.add_permits(1);
        job.await.unwrap();
        let out = gateway.paid_out.lock().unwrap().clone();
        assert_eq!(minor(&store.seen(order).await["amounts"], "refund_due_minor"), 0);
        assert!(
            !out.contains(&uuid(&id(refund))),
            "cổng vẫn được nhờ trả khoản đã chốt là hỏng: người mua nhận hai lần {amount}"
        );
    })
    .await
    .unwrap();
}

/// Ghi tay khoản hoàn số R1 (nhìn thấy ở đối tác), rồi cổng báo chính khoản đang chờ xong với số R1: một lần tiền đi. Và chốt tay hai khoản cùng một số.
#[tokio::test]
async fn hoan_tay_roi_cong_bao_cung_so() {
    TestDatabase::run(async |test| {
        let mut wrong = Vec::new();
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        for way in ["gateway", "settle", "settle-twice"] {
            let order = online(&store, &pan).await;
            let (payment, amount) =
                paid_by_gateway(&store, &fakes, &order, &format!("T-{way}")).await;
            store.step(&order, "cancel").await;
            let uri = format!("/orders/{}/refunds", id(&order));
            let half = 50_000;
            assert!(amount >= 2 * half);
            fakes.gateway.broken.store(true, Ordering::SeqCst);
            let refund = ok(
                &store,
                "boss",
                "POST",
                &uri,
                Some(json!({"key": "1", "amount_minor": half, "payment_id": payment})),
            )
            .await;
            assert_eq!(refund["status"], "pending");
            if way == "settle-twice" {
                fakes.gateway.broken.store(true, Ordering::SeqCst);
                let second = ok(
                    &store,
                    "boss",
                    "POST",
                    &uri,
                    Some(json!({"key": "2", "amount_minor": half, "payment_id": payment})),
                )
                .await;
                ok(
                    &store,
                    "boss",
                    "POST",
                    &format!("{uri}/{}/settle", id(&second)),
                    Some(json!({"refunded": true, "reference": "R1"})),
                )
                .await;
            } else {
                ok(&store, "boss", "POST", &uri, Some(pay("2", "bank_transfer", half, Some("R1"))))
                    .await;
            }
            if way == "gateway" {
                refund_told(
                    &store,
                    &id(&refund),
                    RefundOutcome::Refunded { reference: "r1".into() },
                )
                .await
                .unwrap();
            } else {
                let (status, answer) = call(
                    &store,
                    "boss",
                    "POST",
                    &format!("{uri}/{}/settle", id(&refund)),
                    Some(json!({"refunded": true, "reference": "r 1"})),
                )
                .await;
                // Ghi tay chính lần chuyển đó: ra khoản ghi tay. Khoản khác qua cổng: phải xem lại số.
                let expected = if way == "settle-twice" { 409 } else { 200 };
                assert_eq!(status.as_u16(), expected, "{way}: {answer}");
            }
            let now = row(&store, &order).await;
            // Khoản còn chờ thì chỉ giữ chỗ.
            if now.refunded_minor - now.refunding_minor != half {
                wrong.push(way);
            }
        }
        audit(&store).await;
        assert!(wrong.is_empty(), "một số giao dịch thành hai khoản hoàn: {wrong:?}");
    })
    .await
    .unwrap();
}

/// Đối chứng chiều kia: cổng báo trước, ghi tay sau.
#[tokio::test]
async fn cong_bao_hoan_roi_ghi_tay_cung_so() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let (payment, _) = paid_by_gateway(&store, &fakes, &order, "T").await;
        store.step(&order, "cancel").await;
        let uri = format!("/orders/{}/refunds", id(&order));
        let refund = ok(
            &store,
            "boss",
            "POST",
            &uri,
            Some(json!({"key": "1", "amount_minor": 50_000, "payment_id": payment})),
        )
        .await;
        let number = text(&refund["reference"]).to_lowercase();
        ok(&store, "boss", "POST", &uri, Some(pay("2", "bank_transfer", 50_000, Some(&number))))
            .await;
        assert_eq!(row(&store, &order).await.refunded_minor, 50_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Chốt tay "đã hoàn" (tra nhầm) rồi đối tác báo TỪ CHỐI: sổ nói gì.
#[tokio::test]
async fn chot_da_hoan_roi_doi_tac_tu_choi() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let (payment, amount) = paid_by_gateway(&store, &fakes, &order, "T").await;
        store.step(&order, "cancel").await;
        let uri = format!("/orders/{}/refunds", id(&order));
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let refund = ok(
            &store,
            "boss",
            "POST",
            &uri,
            Some(json!({"key": "1", "amount_minor": amount, "payment_id": payment})),
        )
        .await;
        let settle = format!("{uri}/{}/settle", id(&refund));
        ok(&store, "boss", "POST", &settle, Some(json!({"refunded": true, "reference": "NHAM"})))
            .await;
        let told = refund_told(&store, &id(&refund), RefundOutcome::Refused).await;
        told.unwrap();
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "refund_due_minor"), amount);
        ok(&store, "boss", "POST", &uri, Some(pay("2", "cod", amount, None))).await;
        audit(&store).await;
        // Chốt lại bằng số khác, sau khi đã hoàn cách khác: không lặng lẽ nhận.
        let other = json!({"refunded": true, "reference": "KHAC"});
        refused(&store, "boss", "POST", &settle, Some(other), (409, "orders.payment_conflict"))
            .await;
    })
    .await
    .unwrap();
}

/// Quyền, đơn khác, khoản tay, REST và MCP.
#[tokio::test]
async fn chot_khoan_hoan_quyen_va_don_khac() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let mut made = Vec::new();
        for n in 0..2 {
            let order = online(&store, &pan).await;
            let (payment, amount) = paid_by_gateway(&store, &fakes, &order, &format!("T{n}")).await;
            store.step(&order, "cancel").await;
            fakes.gateway.broken.store(true, Ordering::SeqCst);
            let uri = format!("/orders/{}/refunds", id(&order));
            let refund = ok(&store, "boss", "POST", &uri, Some(json!({"key": "1", "amount_minor": amount - 5, "payment_id": payment}))).await;
            let hand = ok(&store, "boss", "POST", &uri, Some(pay("h", "cod", 5, None))).await;
            made.push((order, refund, hand, payment));
        }
        let no = json!({"refunded": false});
        let uri = |order: &Value, refund: &str| format!("/orders/{}/refunds/{refund}/settle", id(order));
        let gone = (404, "orders.payment_not_found");
        // Khoản của đơn khác, khoản tay, lần trả tiền, ID lạ.
        refused(&store, "boss", "POST", &uri(&made[0].0, &id(&made[1].1)), Some(no.clone()), gone).await;
        refused(&store, "boss", "POST", &uri(&made[0].0, &id(&made[0].2)), Some(no.clone()), gone).await;
        refused(&store, "boss", "POST", &uri(&made[0].0, &made[0].3.to_string()), Some(no.clone()), gone).await;
        refused(&store, "boss", "POST", &uri(&made[0].0, &Uuid::now_v7().to_string()), Some(no.clone()), gone).await;
        for who in ["lan", "nobody", "clerk", ""] {
            let (status, _) = call(&store, who, "POST", &uri(&made[0].0, &id(&made[0].1)), Some(no.clone())).await;
            assert!([401, 403, 404].contains(&status.as_u16()), "{who} {status}");
        }
        assert!(row(&store, &made[0].0).await.refunding_minor > 0);
        for body in [json!({"refunded": true, "reference": "  "}), json!({"refunded": true, "reference": "x".repeat(101)}), json!({"refunded": true, "reference": "a\u{200b}b"}), json!({}), json!({"refunded": true, "reference": "R", "amount_minor": 1})] {
            let (status, _) = call(&store, "boss", "POST", &uri(&made[0].0, &id(&made[0].1)), Some(body.clone())).await;
            assert_eq!(status.as_u16(), 422, "{body}");
        }
        let client = store.mcp("boss").await.unwrap();
        let args = json!({"id": id(&made[0].0), "refund_id": id(&made[1].1), "outcome": {"refunded": false}});
        let answer = client.call_tool(autoxide_testkit::tool("orders.settle_refund", args)).await;
        assert!(answer.is_err() || answer.unwrap().is_error == Some(true));
        let args = json!({"id": id(&made[0].0), "refund_id": id(&made[0].1), "outcome": {"refunded": true, "reference": "R9"}});
        let answer = client.call_tool(autoxide_testkit::tool("orders.settle_refund", args)).await;
        assert_ne!(answer.unwrap().is_error, Some(true));
        client.cancel().await.unwrap();
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Chốt tay, cổng báo hoàn, cổng báo từ chối, hoàn tay, đóng: mọi thứ tự, cùng lúc.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chot_song_song_voi_cong() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let store = Arc::new(store);
        let pan = store.goods("CHAO", 108_000, 90).await;
        let mut ends: BTreeMap<String, usize> = BTreeMap::new();
        for round in 0..30_usize {
            store.clock().advance(Duration::from_mins(5));
            let order = online(&store, &pan).await;
            let (payment, amount) =
                paid_by_gateway(&store, &fakes, &order, &format!("P{round}")).await;
            store.step(&order, "cancel").await;
            let since = row(&store, &order).await.refund_since;
            fakes.gateway.broken.store(true, Ordering::SeqCst);
            let uri = format!("/orders/{}/refunds", id(&order));
            let refund = id(&ok(
                &store,
                "boss",
                "POST",
                &uri,
                Some(json!({"key": "1", "amount_minor": amount, "payment_id": payment})),
            )
            .await);
            let settle = format!("{uri}/{refund}/settle");
            let mut commands = vec![
                ("boss", "POST", settle.clone(), Some(json!({"refunded": false}))),
                ("boss", "POST", uri.clone(), Some(pay("h", "cod", amount, None))),
            ];
            if round % 2 == 0 {
                commands.push((
                    "boss",
                    "POST",
                    settle.clone(),
                    Some(json!({"refunded": true, "reference": "RR"})),
                ));
            }
            let outcome = if round % 3 == 0 {
                RefundOutcome::Refused
            } else {
                RefundOutcome::Refunded { reference: "rr".into() }
            };
            let (other, clock) = (store.clone(), store.clock().clone());
            let told = tokio::spawn(async move {
                clock
                    .run(refund_told(&other, &refund, outcome))
                    .await
                    .map_err(|e| e.code().to_owned())
            });
            let answers = at_once(&store, commands).await;
            let told = told.await.unwrap();
            let now = row(&store, &order).await;
            assert_eq!(now.refunding_minor, 0);
            assert!(now.refunded_minor == amount || now.refunded_minor == 0);
            assert_eq!(now.refund_since, if now.refunded_minor == 0 { since } else { None });
            let codes: Vec<_> = answers.iter().map(|(s, _)| *s).collect();
            *ends.entry(format!("{told:?} {codes:?} -> {}", now.refunded_minor)).or_default() += 1;
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Ghi tay và cổng báo cùng một số, cùng lúc, đủ kiểu viết.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ghi_tay_va_cong_cung_luc() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let store = Arc::new(store);
        let pan = store.goods("CHAO", 108_000, 90).await;
        for round in 0..30 {
            store.clock().advance(Duration::from_mins(5));
            let order = online(&store, &pan).await;
            ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({})))
                .await;
            let (payment, amount) = *fakes.gateway.started.lock().unwrap().last().unwrap();
            let uri = format!("/orders/{}/payments", id(&order));
            let commands = vec![
                (
                    "boss",
                    "POST",
                    uri.clone(),
                    Some(pay("a", "bank_transfer", amount, Some(&format!("ft {round} x")))),
                ),
                (
                    "boss",
                    "POST",
                    uri.clone(),
                    Some(pay("b", "cod", amount, Some(&format!("FT{round}\u{a0}X")))),
                ),
            ];
            let mut told = Vec::new();
            for _ in 0..2 {
                let (other, clock) = (store.clone(), store.clock().clone());
                told.push(tokio::spawn(async move {
                    clock
                        .run(reports(&other, payment, &format!("Ft{round}X"), amount))
                        .await
                        .map_err(|e| e.code().to_owned())
                }));
            }
            let answers = at_once(&store, commands).await;
            for one in told {
                one.await.unwrap().unwrap();
            }
            assert!(answers.iter().all(|(s, _)| *s == 200), "{answers:?}");
            let now = row(&store, &order).await;
            assert_eq!(now.paid_minor, amount, "lần {round}");
            // Hoàn lại được đủ, bằng đường nào cũng được.
            store.step(&order, "cancel").await;
            ok(
                &store,
                "boss",
                "POST",
                &format!("/orders/{}/refunds", id(&order)),
                Some(pay("r", "cod", amount, None)),
            )
            .await;
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Số giao dịch dài mà chữ hoa của nó dài hơn chữ thường.
#[tokio::test]
async fn so_giao_dich_no_ra_khi_viet_hoa() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        let uri = format!("/orders/{}/payments", id(&order));
        let (status, answer) = call(
            &store,
            "boss",
            "POST",
            &uri,
            Some(pay("a", "bank_transfer", 10, Some(&"ß".repeat(100)))),
        )
        .await;
        assert!(status.as_u16() < 500, "{status} {answer}");
    })
    .await
    .unwrap();
}

/// Đơn trả đủ nhiều lần qua cổng (hơn số đã đồng ý) rồi hoàn từng khoản; đóng đơn; hạn hoàn.
#[tokio::test]
async fn tra_nhieu_hon_so_dong_y_roi_hoan() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let (payment, amount) = paid_by_gateway(&store, &fakes, &order, "A").await;
        reports(&store, payment, "B", amount).await.unwrap();
        reports(&store, payment, "C", amount).await.unwrap();
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let refunds = format!("/orders/{}/refunds", id(&order));
        refused(
            &store,
            "boss",
            "POST",
            &format!("/orders/{}/complete", id(&order)),
            None,
            (409, "orders.refund_due"),
        )
        .await;
        let extra: Vec<String> =
            store.seen(&order).await["payments"].as_array().unwrap().iter().map(id).collect();
        assert_eq!(extra.len(), 3);
        for (n, one) in extra.iter().skip(1).enumerate() {
            ok(
                &store,
                "boss",
                "POST",
                &refunds,
                Some(json!({"key": format!("{n}"), "amount_minor": amount, "payment_id": one})),
            )
            .await;
        }
        refused(
            &store,
            "boss",
            "POST",
            &refunds,
            Some(json!({"key": "z", "amount_minor": 1, "payment_id": extra[0]})),
            (409, "orders.more_than_refundable"),
        )
        .await;
        let now = row(&store, &order).await;
        assert_eq!((now.refund_since, now.refunded_minor), (None, 2 * amount));
        store.step(&order, "complete").await;
        // Tiền tới sau khi đóng: ghi được, hoàn được.
        reports(&store, payment, "D", amount).await.unwrap();
        assert!(row(&store, &order).await.refund_since.is_some());
        ok(&store, "boss", "POST", &refunds, Some(pay("y", "cod", amount, None))).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Một số của cổng cho hai đơn cùng lúc; cùng một đơn cùng lúc.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mot_so_cong_hai_don_cung_luc() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let store = Arc::new(store);
        let pan = store.goods("CHAO", 108_000, 90).await;
        for round in 0..20 {
            store.clock().advance(Duration::from_mins(5));
            let mut payments = Vec::new();
            let mut orders = Vec::new();
            for _ in 0..2 {
                let order = online(&store, &pan).await;
                ok(
                    &store,
                    "lan",
                    "POST",
                    &format!("/orders/me/{}/pay", id(&order)),
                    Some(json!({})),
                )
                .await;
                payments.push(*fakes.gateway.started.lock().unwrap().last().unwrap());
                orders.push(order);
            }
            let mut told = Vec::new();
            for n in 0..4 {
                let (payment, amount) = payments[n % 2];
                let (other, clock) = (store.clone(), store.clock().clone());
                told.push(tokio::spawn(async move {
                    clock
                        .run(reports(&other, payment, &format!("X{round}"), amount))
                        .await
                        .map_err(|e| e.code().to_owned())
                }));
            }
            let mut answers = Vec::new();
            for one in told {
                answers.push(one.await.unwrap());
            }
            let paid: Vec<i64> = {
                let mut all = Vec::new();
                for order in &orders {
                    all.push(row(&store, order).await.paid_minor);
                }
                all
            };
            assert_eq!(paid.iter().filter(|one| **one > 0).count(), 1, "{paid:?} {answers:?}");
            for (n, answer) in answers.iter().enumerate() {
                if paid[n % 2] > 0 {
                    assert_eq!(answer, &Ok(()));
                } else {
                    assert_eq!(answer, &Err("orders.payment_conflict".to_owned()));
                }
            }
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Quyền hoàn tiền ở nút khác: khoản hoàn của nút này như không có.
#[tokio::test]
async fn chot_khoan_hoan_o_nut_khac() {
    use autoxide_kernel::access::{Grant, Principal, Scope};
    TestDatabase::run(async |test| {
        let gateway = Arc::new(Slow { started: Mutex::default(), paid_out: Mutex::default(), down: AtomicBool::new(true), hold: AtomicBool::new(false), entered: Semaphore::new(0), go: Semaphore::new(0) });
        let tree = Tree::planned();
        let only = |user: u128, org: OrgId, names: &[&str]| Principal::with_grants(Uuid::from_u128(user), names.iter().map(|name| ((*name).to_owned(), Grant::new(org, Scope::Subtree))).collect::<Vec<_>>());
        let app = people(builder(test).module(SlowModule(gateway.clone())))
            .principal("at-a", only(0x901, tree.a, &["orders.refund"]))
            .principal("at-b", only(0x902, tree.b, &["orders.refund", "orders.read"]))
            .principal("reads-a", only(0x903, tree.a, &["orders.read", "orders.payments.write"]))
            .build().await.unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let tree = tree.plant(&app.default_tenant()).await;
        let a = tree.a.as_uuid();
        let service = goods_at(&app, "SUA", 50_000, None, Some(tree.a), "service").await;
        let body = json!({"key": "1", "org_id": a, "name": "X", "phone": "0912000111", "payment_method": "fakepay", "lines": [{"variant_id": service, "quantity": 1}]});
        let order = ok(&app, "boss", "POST", "/orders", Some(body)).await;
        let tenant = app.default_tenant();
        let row = Payment { id: Uuid::now_v7(), settled_by_hand: false,
 owed_since: None,
 recorded_as: None, confirmed: false, tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()), order_id: uuid(&id(&order)), org_id: a, kind: "payment".into(), method: "fakepay".into(), status: "pending".into(), amount_minor: 50_000, currency: "VND".into(), reference: None, dedupe: None, dedupe_space: tenant.id().as_uuid(), request_key: None, payment_id: None, return_id: None, note: None, created_by: None, created_by_kind: "system".into(), created_at: Timestamp::now(), settled_at: None, updated_at: Timestamp::now() };
        let write = tenant.db().begin_write().await.unwrap();
        write.insert(row.clone()).exec().await.unwrap();
        write.commit().await.unwrap();
        let orders = app.api::<dyn Orders>().unwrap();
        orders.payment_result(&tenant, "fakepay", PaymentResult::new(row.id, "T", PaymentOutcome::Paid { amount_minor: 50_000, currency: Currency::VND })).await.unwrap();
        ok(&app, "boss", "POST", &format!("/orders/{}/cancel", id(&order)), Some(json!({"reason": "other"}))).await;
        let refund = ok(&app, "boss", "POST", &format!("/orders/{}/refunds", id(&order)), Some(json!({"key": "1", "amount_minor": 50_000, "payment_id": row.id}))).await;
        let uri = format!("/orders/{}/refunds/{}/settle", id(&order), id(&refund));
        let none = format!("/orders/{}/refunds/{}/settle", Uuid::now_v7(), id(&refund));
        for refunded in [json!({"refunded": false}), json!({"refunded": true, "reference": "R"})] {
            refused(&app, "at-b", "POST", &uri, Some(refunded.clone()), (404, "orders.order_not_found")).await;
            refused(&app, "at-b", "POST", &none, Some(refunded.clone()), (404, "orders.order_not_found")).await;
            let (status, answer) = call(&app, "reads-a", "POST", &uri, Some(refunded.clone())).await;
            assert_eq!(status.as_u16(), 403, "{answer}");
        }
        let (status, answer) = call(&app, "at-a", "POST", &uri, Some(json!({"refunded": false}))).await;
        assert!(status.is_success(), "{answer}");
    })
    .await
    .unwrap();
}
