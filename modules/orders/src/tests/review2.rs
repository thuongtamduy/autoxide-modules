//! Phản ví dụ cho lần sửa sau lượt kiểm độc lập.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use modules_money::Discount;
use tokio::sync::oneshot;

use super::plugs::{Fakes, plugged};
use super::*;
use crate::api::{
    AppliedDiscount, DiscountAnswer, DiscountOffer, DiscountQuery, DiscountUse, Discounts, Orders,
    PaymentOutcome, PaymentResult, RefundOutcome,
};

async fn rows(store: &Store) -> Vec<Order> {
    let tenant = store.default_tenant();
    tenant.db().read_latest().find::<Order>().order_asc(Order::ID).all().await.unwrap()
}

async fn row(store: &Store, order: &Value) -> Order {
    let wanted = uuid(&id(order));
    rows(store).await.into_iter().find(|row| row.id == wanted).unwrap()
}

/// Mã `G` giảm 1.000 đ; lần lấy mã đứng chờ ở cửa khi `closed`.
#[derive(Default)]
struct Gate {
    closed: AtomicBool,
    waiting: Mutex<Vec<oneshot::Sender<()>>>,
    used: Mutex<Vec<Uuid>>,
}

#[autoxide_kernel::async_trait]
impl Discounts for Gate {
    async fn offers(
        &self,
        _: &TenantContext,
        query: DiscountQuery<'_>,
    ) -> Result<DiscountAnswer, Error> {
        let amount = modules_money::Money::new(1_000, query.currency);
        let discount = Discount::amount(amount).map_err(Error::internal)?;
        let codes = query.codes.iter();
        Ok(DiscountAnswer::new(
            codes
                .map(|code| DiscountOffer::new("Giảm", discount.clone()).with_code(code.clone()))
                .collect(),
        ))
    }

    async fn shipping(
        &self,
        _: &TenantContext,
        _: DiscountQuery<'_>,
        _: &[AppliedDiscount],
        _: i64,
    ) -> Result<DiscountAnswer, Error> {
        Ok(DiscountAnswer::default())
    }

    async fn take(&self, _: &TenantContext, id: Uuid, _: DiscountUse<'_>) -> Result<(), Error> {
        if self.closed.load(Ordering::SeqCst) {
            let (open, opened) = oneshot::channel();
            self.waiting.lock().unwrap().push(open);
            opened.await.unwrap();
        }
        let mut used = self.used.lock().unwrap();
        if !used.contains(&id) {
            used.push(id);
        }
        Ok(())
    }

    async fn release(&self, _: &TenantContext, id: Uuid) -> Result<(), Error> {
        self.used.lock().unwrap().retain(|one| *one != id);
        Ok(())
    }
}

impl Gate {
    async fn until_waiting(&self, count: usize) {
        for _ in 0..500 {
            if self.waiting.lock().unwrap().len() >= count {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("không ai tới cửa");
    }

    fn let_first_in(&self) {
        self.waiting.lock().unwrap().remove(0).send(()).unwrap();
    }
}

struct GateModule(Arc<Gate>);

impl Module for GateModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("gate", "Discounts that wait, for tests.").depends_on(["orders"])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.require::<dyn Orders>()?.plug_discounts(self.0.clone())
    }
}

async fn gated(test: &TestDatabase) -> (Arc<Store>, Arc<Gate>) {
    let gate = Arc::new(Gate::default());
    let mut all = everything();
    all.push("customers.merge");
    let app = people(builder(test).module(GateModule(gate.clone())))
        .user("chief", 0xc41ef, &all)
        .build()
        .await
        .unwrap();
    (Arc::new(stock_up(app).await), gate)
}

type Answer = tokio::task::JoinHandle<(StatusCode, Value)>;

fn sends(store: &Arc<Store>, who: &'static str, uri: &'static str, body: Value) -> Answer {
    let (store, clock) = (store.clone(), store.clock().clone());
    tokio::spawn(async move { clock.run(call(&store, who, "POST", uri, Some(body))).await })
}

fn code(answer: &(StatusCode, Value)) -> (u16, String) {
    (answer.0.as_u16(), answer.1["code"].as_str().unwrap_or_default().to_owned())
}

/// Cửa hàng đã nhận đơn chuyển khoản rồi giảm hết tiền: không ai còn phải làm gì, đơn không được tự huỷ.
#[tokio::test]
async fn r2_nhan_roi_giam_ve_khong_thi_khong_tu_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let mut orders = Vec::new();
        for steps in [&["confirm"][..], &["confirm", "prepare"]] {
            let (order, _) =
                store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
            store.step(&order, "confirm").await;
            let free =
                json!({"discount": {"percent": "100", "label": "Tặng"}, "shipping_fee_minor": 0});
            let uri = format!("/orders/{}/lower-price", id(&order));
            let after = ok(&store, "boss", "POST", &uri, Some(free)).await;
            assert_eq!((minor(&after, "due_minor"), &after["payment_status"]), (0, &json!("paid")));
            store.steps(&order, &steps[1..]).await;
            orders.push(order);
        }
        pass(&store, Duration::from_hours(30)).await;
        let mut seen = Vec::new();
        for order in &orders {
            let row = row(&store, order).await;
            seen.push((row.status, row.cancel_reason));
        }
        audit(&store).await;
        assert_eq!(seen, [("confirmed".to_owned(), None), ("preparing".to_owned(), None)]);
    })
    .await
    .unwrap();
}

async fn pays_online(store: &Store, fakes: &Fakes, order: &Value, reference: &str) -> (Uuid, i64) {
    let uri = format!("/orders/me/{}/pay", id(order));
    let (status, _) = call(store, "lan", "POST", &uri, Some(json!({}))).await;
    let (payment, amount) = *fakes.gateway.started.lock().unwrap().last().unwrap();
    assert!(status.is_success() || reference == "T2");
    let outcome = PaymentOutcome::Paid { amount_minor: amount, currency: Currency::VND };
    let result = PaymentResult::new(payment, reference, outcome);
    let orders = store.api::<dyn Orders>().unwrap();
    orders.payment_result(&store.default_tenant(), "fakepay", result).await.unwrap();
    (payment, amount)
}

async fn refund_told(store: &Store, refund: &str, outcome: RefundOutcome) -> Result<(), Error> {
    let orders = store.api::<dyn Orders>().unwrap();
    orders.refund_result(&store.default_tenant(), "fakepay", uuid(refund), outcome).await
}

fn refunded() -> RefundOutcome {
    RefundOutcome::Refunded { reference: "R1".to_owned() }
}

/// Từ chối → hoàn tay → "đã hoàn": người mua nhận hai lần. Phải báo lỗi (DECISIONS), không được lặng lẽ biến thành "người mua còn nợ".
#[tokio::test]
async fn r2_hoan_hai_lan_khi_don_con_song() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let change = json!({"payment_method": "fakepay", "shipping_method": "nhanh"});
        let order = store.buys("lan", &[(&pan, 1)], change).await;
        let (payment, amount) = pays_online(&store, &fakes, &order, "T1").await;
        pays_online(&store, &fakes, &order, "T2").await;
        store.step(&order, "confirm").await;
        fakes.gateway.refuses.store(true, Ordering::SeqCst);
        let uri = format!("/orders/{}/refunds", id(&order));
        let body = json!({"key": "1", "amount_minor": amount, "payment_id": payment});
        let refund = ok(&store, "boss", "POST", &uri, Some(body)).await;
        assert_eq!(refund["status"], "failed");
        let body = json!({"key": "2", "amount_minor": amount, "method": "cod"});
        ok(&store, "boss", "POST", &uri, Some(body)).await;
        let told = refund_told(&store, &id(&refund), refunded()).await;
        let seen = store.seen(&order).await;
        audit(&store).await;
        let ship =
            call(&store, "boss", "POST", &format!("/orders/{}/ship", id(&order)), Some(json!({})))
                .await;
        assert!(
            told.is_err(),
            "không báo gì; tiền: {} {}; hạn: {}; giao hàng: {:?}",
            seen["payment_status"],
            seen["amounts"],
            seen["expires_at"],
            code(&ship),
        );
    })
    .await
    .unwrap();
}

/// Đối tác nói cả hai thứ, nhiều lần, cùng lúc: kết cục là "đã hoàn" một lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_doi_tac_doi_y_song_song() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let store = Arc::new(store);
        let pan = store.goods("CHAO", 108_000, 50).await;
        for round in 0..6 {
            let change = json!({"payment_method": "fakepay", "shipping_method": "nhanh"});
            let order = store.buys("lan", &[(&pan, 1)], change).await;
            let (payment, amount) = pays_online(&store, &fakes, &order, &format!("P{round}")).await;
            store.step(&order, "cancel").await;
            fakes.gateway.broken.store(true, Ordering::SeqCst);
            let uri = format!("/orders/{}/refunds", id(&order));
            let body = json!({"key": "1", "amount_minor": amount, "payment_id": payment});
            let refund = id(&ok(&store, "boss", "POST", &uri, Some(body)).await);
            let tasks: Vec<_> = (0..8)
                .map(|n| {
                    let (store, clock, refund) =
                        (store.clone(), store.clock().clone(), refund.clone());
                    let what = if n % 2 == 0 { RefundOutcome::Refused } else { refunded() };
                    tokio::spawn(async move { clock.run(refund_told(&store, &refund, what)).await })
                })
                .collect();
            for task in tasks {
                task.await.unwrap().unwrap();
            }
            let row = row(&store, &order).await;
            assert_eq!(
                (row.refunded_minor, row.payment_status.as_str(), row.refund_since),
                (amount, "refunded", None)
            );
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Giỏ được gộp vào tài khoản đúng lúc đang đặt: không đơn nào, hàng và mã được nhả, giỏ còn ở tài khoản; gửi lại cùng khoá cũng vậy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_gop_gio_giua_luc_dat() {
    TestDatabase::run(async |test| {
        let (store, gate) = gated(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let cart = store.guest_cart(&[(&pan, 2)]).await;
        let mut body = store.order("k", 245_000);
        merge(&mut body, json!({"cart_key": cart, "discount_codes": ["G"]}));
        gate.closed.store(true, Ordering::SeqCst);
        let first = sends(&store, "", "/orders/checkout", body.clone());
        gate.until_waiting(1).await;
        ok(&store, "lan", "POST", "/orders/cart/merge", Some(json!({"cart_key": cart}))).await;
        gate.let_first_in();
        assert_eq!(code(&first.await.unwrap()), (409, "orders.cart_empty".to_owned()));
        gate.closed.store(false, Ordering::SeqCst);
        assert_eq!(store.stock_of(&pan).await, (9, 0, 9));
        assert_eq!(gate.used.lock().unwrap().len(), 0);
        assert_eq!(rows(&store).await.len(), 0);
        let again = call(&store, "", "POST", "/orders/checkout", Some(body)).await;
        assert_eq!(code(&again).0, 409, "{again:?}");
        store.checks_out("lan", None, json!({})).await;
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Hai lệnh CÙNG khoá đang chạy, giỏ bị xoá: không kẹt, không sót hàng giữ, không sót mã.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_cung_khoa_gio_mat_giua_chung() {
    TestDatabase::run(async |test| {
        let (store, gate) = gated(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let cart = store.guest_cart(&[(&pan, 2)]).await;
        let mut body = store.order("k", 245_000);
        merge(&mut body, json!({"cart_key": cart, "discount_codes": ["G"]}));
        gate.closed.store(true, Ordering::SeqCst);
        let first = sends(&store, "", "/orders/checkout", body.clone());
        gate.until_waiting(1).await;
        let second = sends(&store, "", "/orders/checkout", body.clone());
        gate.until_waiting(2).await;
        ok(&store, "lan", "POST", "/orders/cart/merge", Some(json!({"cart_key": cart}))).await;
        gate.let_first_in();
        let first = code(&first.await.unwrap());
        gate.closed.store(false, Ordering::SeqCst);
        gate.let_first_in();
        let second = second.await.unwrap();
        assert_eq!(rows(&store).await.len(), 0);
        assert_eq!(store.stock_of(&pan).await, (9, 0, 9));
        assert_eq!(
            gate.used.lock().unwrap().len(),
            0,
            "lượt dùng mã của lần đặt đã bỏ: {first:?} {second:?}"
        );
        assert_eq!((first.0, code(&second).0), (409, 409), "{first:?} {second:?}");
    })
    .await
    .unwrap();
}

/// Hàng thêm vào giỏ trong lúc đang đặt thì ở lại.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_them_hang_giua_luc_dat() {
    TestDatabase::run(async |test| {
        let (store, gate) = gated(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let pot = store.goods("NOI", 108_000, 9).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let mut body = store.order("k", 137_000);
        merge(&mut body, json!({"cart_key": cart, "discount_codes": ["G"]}));
        gate.closed.store(true, Ordering::SeqCst);
        let first = sends(&store, "", "/orders/checkout", body.clone());
        gate.until_waiting(1).await;
        for (variant, count) in [(&pan, 2), (&pot, 1)] {
            let more =
                json!({"cart_key": cart, "variant_id": variant, "quantity": count, "add": true});
            ok(&store, "", "POST", "/orders/cart/lines", Some(more)).await;
        }
        gate.let_first_in();
        assert_eq!(code(&first.await.unwrap()).0, 200);
        gate.closed.store(false, Ordering::SeqCst);
        let placed = store.checks_out("", Some(&cart), json!({})).await;
        let lines = placed["order"]["lines"].as_array().unwrap().iter();
        let mut lines: Vec<_> = lines
            .filter(|line| line["variant_id"].is_string())
            .map(|line| (text(&line["variant_id"]), minor(line, "quantity")))
            .collect();
        lines.sort();
        let mut wanted = vec![(pan.clone(), 2), (pot.clone(), 1)];
        wanted.sort();
        assert_eq!(lines, wanted);
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Hai khoá, giỏ lớn thêm ở giữa: món đã mua ở đơn đầu không được mua lần nữa ở đơn sau.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_hai_khoa_gio_trung_mot_phan() {
    TestDatabase::run(async |test| {
        let (store, gate) = gated(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let pot = store.goods("NOI", 108_000, 9).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let order = |key: &str, total: i64| {
            let mut body = store.order(key, total);
            merge(&mut body, json!({"cart_key": cart, "discount_codes": ["G"]}));
            body
        };
        gate.closed.store(true, Ordering::SeqCst);
        let first = sends(&store, "", "/orders/checkout", order("a", 137_000));
        gate.until_waiting(1).await;
        let more = json!({"cart_key": cart, "variant_id": pot, "quantity": 1});
        ok(&store, "", "POST", "/orders/cart/lines", Some(more)).await;
        let second = sends(&store, "", "/orders/checkout", order("b", 245_000));
        gate.until_waiting(2).await;
        gate.let_first_in();
        assert_eq!(code(&first.await.unwrap()).0, 200);
        gate.let_first_in();
        let second = code(&second.await.unwrap());
        audit(&store).await;
        assert_eq!(store.stock_of(&pan).await.1, 1, "giỏ chỉ có MỘT chảo; đơn thứ hai: {second:?}");
    })
    .await
    .unwrap();
}

/// Hồ sơ khách gộp đúng lúc nhân viên đang nhập đơn cho hồ sơ cũ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_gop_ho_so_giua_luc_nhap_don() {
    TestDatabase::run(async |test| {
        let (store, gate) = gated(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let mut ids = Vec::new();
        for (name, email) in [("Cũ", "cu@example.com"), ("Mới", "moi@example.com")] {
            let body = json!({"org_id": root(&store).as_uuid(), "name": name, "email": email});
            ids.push(id(&ok(&store, "boss", "POST", "/customers", Some(body)).await));
        }
        gate.closed.store(true, Ordering::SeqCst);
        let body = json!({"key": "1", "org_id": root(&store).as_uuid(), "customer_id": ids[0], "payment_method": "cod",
            "lines": [{"variant_id": pan, "quantity": 1}], "shipping_method": store.pickup, "discount_codes": ["G"]});
        let first = sends(&store, "boss", "/orders", body);
        gate.until_waiting(1).await;
        let body = json!({"source_id": ids[0], "source_version": "*"});
        ok(&store, "chief", "POST", &format!("/customers/{}/merge", ids[1]), Some(body)).await;
        drain(&store).await;
        gate.let_first_in();
        assert_eq!(code(&first.await.unwrap()).0, 200);
        drain(&store).await;
        assert_eq!(rows(&store).await[0].customer_id, Some(uuid(&ids[1])));
    })
    .await
    .unwrap();
}

/// Khoá, số giao dịch, trần: gửi song song, đổi từng thứ, sau khi giảm giá xuống dưới số đã trả.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_ghi_tien_tay() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        let uri: &'static str = format!("/orders/{}/payments", id(&order)).leak();
        let pay = |key: &str, amount: i64, method: &str, reference: Option<&str>| json!({"key": key, "method": method, "amount_minor": amount, "reference": reference});
        let first = pay("k", 50_000, "bank_transfer", Some("GD1"));
        ok(&store, "boss", "POST", uri, Some(first)).await;
        // Cùng khoá với hai số giao dịch, cùng số giao dịch với nhiều khoá, tất cả cùng lúc.
        let tasks: Vec<_> = (0..8)
            .map(|n| {
                let reference = if n < 4 { "GD1" } else { "GD2" };
                let key = if n % 2 == 0 { "k".to_owned() } else { format!("k{n}") };
                sends(&store, "boss", uri, pay(&key, 50_000, "bank_transfer", Some(reference)))
            })
            .collect();
        for task in tasks {
            let answer = task.await.unwrap();
            assert!([200, 409].contains(&answer.0.as_u16()), "{answer:?}");
        }
        assert_eq!(row(&store, &order).await.paid_minor, 100_000);
        for body in [pay("k", 50_000, "cod", None), pay("k", 1, "bank_transfer", Some("GD1"))] {
            refused(&store, "boss", "POST", uri, Some(body), (409, "orders.payment_conflict")).await;
        }
        // Giảm xuống dưới số đã trả: trần vẫn là số người mua đã đồng ý trả, và không phải lỗi máy chủ.
        let less = json!({"discount": {"amount_minor": 60_000, "label": "Bớt"}});
        ok(&store, "boss", "POST", &format!("/orders/{}/lower-price", id(&order)), Some(less)).await;
        refused(&store, "boss", "POST", uri, Some(pay("z", 38_001, "cod", None)), (409, "orders.more_than_due")).await;
        // Khoá của khoản hoàn là một dãy khác.
        let back = json!({"key": "k", "method": "cod", "amount_minor": 22_000});
        let back = ok(&store, "boss", "POST", &format!("/orders/{}/refunds", id(&order)), Some(back)).await;
        assert_eq!(back["kind"], "refund");
        let row = row(&store, &order).await;
        assert_eq!((row.refunded_minor, row.expires_at, row.stock.as_str()), (22_000, None, "held"));
        pass(&store, Duration::from_hours(30)).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đơn trả tiền khi nhận có cọc: chưa đủ thì vẫn chờ cửa hàng tới hạn, đủ thì thôi; đang thiếu hàng thì vẫn là thiếu hàng.
#[tokio::test]
async fn r2_coc_va_don_khong_dong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (deposit, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.pays(&deposit, 30_000).await;
        let (full, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.pays(&full, 138_000).await;
        let (kept, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.pays(&kept, 30_000).await;
        store.step(&kept, "confirm").await;
        pass(&store, Duration::from_hours(80)).await;
        let mut seen = Vec::new();
        for order in [&deposit, &full, &kept] {
            let row = row(&store, order).await;
            seen.push((row.status, row.expires_at.is_some(), row.stock));
        }
        let wanted = [
            ("cancelled", false, "released"),
            ("pending", false, "held"),
            ("confirmed", false, "held"),
        ];
        assert_eq!(seen, wanted.map(|(a, b, c)| (a.to_owned(), b, c.to_owned())));
        assert_eq!(minor(&store.seen(&deposit).await["amounts"], "refund_due_minor"), 30_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Giới hạn đã ghi ở DECISIONS: khoá chỉ nhận lại khoản cũ nhờ trùng số giao dịch thì không được nhớ, nên gửi nó với số giao dịch khác là một khoản mới.
#[tokio::test]
async fn r2_khoa_trung_so_giao_dich_roi_doi_so() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        let uri = format!("/orders/{}/payments", id(&order));
        let mut codes = Vec::new();
        for (key, reference) in [("k1", "FT-001"), ("k2", "FT-001"), ("k2", "FT001")] {
            let body = json!({"key": key, "method": "bank_transfer", "amount_minor": 50_000, "reference": reference});
            codes.push(call(&store, "boss", "POST", &uri, Some(body)).await.0.as_u16());
        }
        assert_eq!((codes, row(&store, &order).await.paid_minor), (vec![200, 200, 200], 100_000));
    })
    .await
    .unwrap();
}
