//! Phản ví dụ của lần kiểm độc lập: mỗi test một điều hợp đồng nói mà code phải giữ. Test đỏ là lỗi còn đó.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::access::Scope;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::Subject;

use super::*;
use crate::api::{
    Orders, PaymentOutcome, PaymentRequest, PaymentResult, PaymentStart, Payments, RefundOutcome,
    RefundRequest,
};

type Command = (&'static str, &'static str, String, Option<Value>);

/// Chạy mọi lệnh cùng lúc trên nhiều luồng; không lệnh nào được hỏng vì lỗi máy chủ.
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

fn post(uri: impl Into<String>, body: Value) -> Command {
    ("boss", "POST", uri.into(), Some(body))
}

/// Sửa thẳng một đơn, như thể máy chủ chết đúng lúc đó.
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

async fn row(store: &Store, order: &Value) -> Order {
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    read.find::<Order>().filter(Order::ID.eq(uuid(&id(order)))).one().await.unwrap().unwrap()
}

/// Lần giữ hiện tại của đơn, như kho thấy.
async fn hold_of(store: &Store, order: &Order) -> inventory::api::Hold {
    let inventory = store.api::<dyn Inventory>().unwrap();
    let key = format!("{}:{}", order.id, order.hold_attempt);
    let hold = inventory.find_hold(&store.default_tenant(), HoldKey::new("orders", &key)).await;
    hold.unwrap().unwrap()
}

/// Cổng thanh toán giả mà lần hoàn nào cũng "đang chờ", tới khi có tin.
#[derive(Default)]
struct SlowGateway {
    started: Mutex<Vec<(Uuid, i64)>>,
    asked: Mutex<Vec<Uuid>>,
    refuses: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl Payments for SlowGateway {
    fn name(&self) -> &'static str {
        "slowpay"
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
        self.asked.lock().unwrap().push(request.refund_id);
        let refuses = self.refuses.load(Ordering::SeqCst);
        Ok(if refuses { RefundOutcome::Refused } else { RefundOutcome::Waiting })
    }
}

struct SlowModule(Arc<SlowGateway>);

impl Module for SlowModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("slowpay", "A slow gateway, for tests.").depends_on(["orders"])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.require::<dyn Orders>()?.plug_payments(self.0.clone())
    }
}

async fn slow(test: &TestDatabase) -> (Store, Arc<SlowGateway>) {
    let gateway = Arc::new(SlowGateway::default());
    let app = people(builder(test).module(SlowModule(gateway.clone()))).build().await.unwrap();
    (stock_up(app).await, gateway)
}

/// Đơn của `lan` trả qua cổng giả, đã trả đủ. Trả (đơn, lần trả tiền, số tiền).
async fn paid_online(store: &Store, gateway: &SlowGateway, variant: &str) -> (Value, Uuid, i64) {
    let order = store.buys("lan", &[(variant, 1)], json!({"payment_method": "slowpay"})).await;
    let uri = format!("/orders/me/{}/pay", id(&order));
    ok(store, "lan", "POST", &uri, Some(json!({}))).await;
    let (payment, amount) = *gateway.started.lock().unwrap().last().unwrap();
    let orders = store.api::<dyn Orders>().unwrap();
    let outcome = PaymentOutcome::Paid { amount_minor: amount, currency: Currency::VND };
    let reference = format!("T-{payment}");
    let result = PaymentResult::new(payment, &reference, outcome);
    orders.payment_result(&store.default_tenant(), "slowpay", result).await.unwrap();
    (order, payment, amount)
}

/// "Đã trả đủ thì không tự huỷ": trả một phần rồi cửa hàng giảm nốt phần còn lại thì đơn cũng đã trả đủ.
#[tokio::test]
async fn giam_het_phan_con_no_thi_khong_tu_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let transfer = json!({"payment_method": "bank_transfer"});
        let less = json!({"discount": {"amount_minor": 38_000, "label": "Bớt"}});
        let mut orders = Vec::new();
        // (bước trước khi trả tiền, bước sau khi giảm giá)
        let cases = [(&[][..], &[][..]), (&["confirm"], &[]), (&["confirm"], &["prepare"])];
        for (before, steps) in cases {
            let (order, _) = store.guest_buys(&[(&pan, 1)], transfer.clone()).await;
            store.steps(&order, before).await;
            store.pays(&order, 100_000).await;
            let uri = format!("/orders/{}/lower-price", id(&order));
            let after = ok(&store, "boss", "POST", &uri, Some(less.clone())).await;
            assert_eq!((minor(&after, "due_minor"), &after["payment_status"]), (0, &json!("paid")));
            store.steps(&order, steps).await;
            orders.push(order);
        }
        pass(&store, Duration::from_hours(30)).await;
        let mut seen = Vec::new();
        for order in &orders {
            seen.push(text(&store.seen(order).await["status"]));
        }
        assert_eq!(seen, ["pending", "confirmed", "preparing"]);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// "Sent again with the same `key` or `reference`: nothing more is recorded": cùng khoá mà sửa lại mã giao dịch thì không được thành hai lần tiền vào.
#[tokio::test]
async fn cung_khoa_khac_ma_giao_dich_khong_ghi_tien_hai_lan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 2)], json!({"payment_method": "bank_transfer"})).await;
        let uri = format!("/orders/{}/payments", id(&order));
        for reference in ["FT26354-001", "FT26354001"] {
            let body = json!({"key": "lan-1", "method": "bank_transfer", "amount_minor": 123_000, "reference": reference});
            call(&store, "boss", "POST", &uri, Some(body)).await;
        }
        assert_eq!(minor(&store.seen(&order).await["amounts"], "paid_minor"), 123_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Tiền mặt người giao hàng đã thu mà cửa hàng ghi sau khi hàng trả về: tiền có thật nên phải ghi được, và thành tiền phải hoàn.
#[tokio::test]
async fn tien_thu_ho_ghi_sau_khi_nhan_hang_tra() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 2)], json!({})).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let part = order["lines"][0]["parts"][0]["id"].clone();
        let body = json!({"order_id": id(&order), "key": "1", "reason": "damaged", "lines": [{"part_id": part, "quantity": 1}]});
        let back = ok(&store, "boss", "POST", "/orders/returns", Some(body)).await;
        let uri = format!("/orders/returns/{}/receive", id(&back));
        ok(&store, "boss", "POST", &uri, Some(json!({}))).await;
        // Người mua đã đưa đủ 246.000 cho người giao hàng; đối tác chuyển lại sau vài ngày.
        let uri = format!("/orders/{}/payments", id(&order));
        let body = json!({"key": "cod", "method": "cod", "amount_minor": 246_000});
        let (status, answer) = call(&store, "boss", "POST", &uri, Some(body)).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
        assert_eq!(minor(&store.seen(&order).await["amounts"], "refund_due_minor"), 108_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Gia hạn đúng lúc tiền tới: đơn đã trả đủ thì kho phải giữ không hạn, không phải giữ tới hạn cũ rồi tự nhả.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gia_han_song_song_voi_tra_tien() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 99).await;
        let mut wrong = Vec::new();
        for round in 0..58 {
            let change = json!({"payment_method": "bank_transfer"});
            // Mỗi tài khoản chỉ đặt được 30 đơn một giờ.
            let who = if round % 2 == 0 { "minh" } else { "lan" };
            let order = store.buys(who, &[(&pan, 1)], change).await;
            let uri = format!("/orders/{}", id(&order));
            let pay = json!({"key": "1", "method": "bank_transfer", "amount_minor": 138_000, "reference": "GD1"});
            let extend = |day: u32| {
                let until = json!({"until": format!("2026-12-{day}T03:00:00Z")});
                post(format!("{uri}/extend"), until)
            };
            let commands = vec![extend(24), extend(25), post(format!("{uri}/payments"), pay), extend(26)];
            let answers = at_once(&store, commands).await;
            let order = row(&store, &order).await;
            assert_eq!((order.paid_minor, order.expires_at), (138_000, None), "{answers:?}");
            let hold = hold_of(&store, &order).await;
            if order.stock == stock::HELD && hold.until.is_some() {
                wrong.push((round, hold.until));
            }
        }
        assert_eq!(wrong, [], "kho sẽ tự nhả hàng của đơn đã trả đủ");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Máy chủ chết giữa "đã giữ" và "ghi là đã giữ", rồi đơn được gia hạn: kho phải giữ tới hạn mới.
#[tokio::test]
async fn giu_lai_dut_giua_chung_roi_gia_han() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        force!(store, &order, STOCK = stock::TO_HOLD.to_owned());
        let body = json!({"until": "2026-12-30T03:00:00Z"});
        let uri = format!("/orders/{}/extend", id(&order));
        ok(&store, "boss", "POST", &uri, Some(body)).await;
        let order = row(&store, &order).await;
        let hold = hold_of(&store, &order).await;
        assert_eq!(order.stock, stock::HELD);
        assert!(hold.until >= order.expires_at, "{:?} {:?}", hold.until, order.expires_at);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Nhân viên nhánh B không đọc được khách của nhánh A bằng `customers`; nhập một đơn cho khách đó rồi đọc đơn cũng không được ra tên, email, số điện thoại.
#[tokio::test]
async fn nhap_don_khong_doc_duoc_khach_cua_nhanh_khac() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let all: Vec<(&str, Scope)> =
            everything().into_iter().map(|name| (name, Scope::Subtree)).collect();
        let app =
            people(builder(test)).member("south", 0x20, tree.b, &all).build().await.unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let tree = tree.plant(&app.default_tenant()).await;
        let (a, b) = (tree.a.as_uuid(), tree.b.as_uuid());
        let body = json!({"org_id": a, "name": "BIMATCUAA", "email": "bimat@example.com", "phone": "0912345678"});
        let customer = id(&ok(&app, "boss", "POST", "/customers", Some(body)).await);
        let (status, _) = call(&app, "south", "GET", &format!("/customers/{customer}"), None).await;
        assert_eq!(status.as_u16(), 404);
        let service = goods_at(&app, "SUA", 50_000, None, Some(tree.b), "service").await;
        let body = json!({"key": "1", "org_id": b, "customer_id": customer, "payment_method": "cod",
            "lines": [{"variant_id": service, "quantity": 1}]});
        let (status, made) = call(&app, "south", "POST", "/orders", Some(body)).await;
        if status.is_success() {
            let uri = format!("/orders/{}", id(&made["data"]));
            let seen = ok(&app, "south", "GET", &uri, None).await;
            assert!(!seen.to_string().contains("BIMATCUAA"), "{}", seen["buyer"]);
        }
    })
    .await
    .unwrap();
}

/// Hơn 200 khoản hoàn đang chờ đối tác: khoản đứng sau cũng phải được hỏi lại.
#[tokio::test]
async fn khoan_hoan_dung_sau_van_duoc_hoi_lai() {
    TestDatabase::run(async |test| {
        let (store, gateway) = slow(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, source, _) = paid_online(&store, &gateway, &pan).await;
        store.step(&order, "cancel").await;
        let tenant = store.default_tenant();
        let now = store.clock().now();
        let order = row(&store, &order).await;
        let rows: Vec<Payment> = (0..201)
            .map(|n| Payment {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                order_id: order.id,
                org_id: order.org_id,
                kind: payment_kind::REFUND.to_owned(),
                method: "slowpay".to_owned(),
                status: payment_state::PENDING.to_owned(),
                amount_minor: 1,
                currency: "VND".to_owned(),
                reference: None,
                dedupe: Some(format!("thu:{n}")),
                request_key: None,
                payment_id: Some(source),
                return_id: None,
                note: None,
                created_by: None,
                created_by_kind: "system".to_owned(),
                created_at: now,
                settled_at: None,
                updated_at: now,
            })
            .collect();
        let write = tenant.db().begin_write().await.unwrap();
        write.insert_many(rows.clone()).exec().await.unwrap();
        write.commit().await.unwrap();
        for _ in 0..4 {
            pass(&store, Duration::from_mins(20)).await;
        }
        let asked = gateway.asked.lock().unwrap().clone();
        let never = rows.iter().filter(|row| !asked.contains(&row.id)).count();
        assert_eq!(never, 0, "khoản hoàn không bao giờ được hỏi lại; đã hỏi {} lượt", asked.len());
    })
    .await
    .unwrap();
}

/// Hơn 100 đơn có việc với kho không bao giờ xong được: đơn sau chúng vẫn phải được nhả hàng.
#[tokio::test]
async fn viec_ket_khong_chan_viec_cua_don_khac() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (first, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&first, "cancel").await;
        let model = row(&store, &first).await;
        // Như sau khi tách khách: kho ở lại khách cũ nên lần giữ của các đơn này không còn ở đây.
        let stuck: Vec<Order> = (0..100)
            .map(|n| Order {
                id: Uuid::now_v7(),
                number: Some(format!("DH261219-{n:04}")),
                checkout_key: format!("ket-{n}"),
                stock: stock::TO_TAKE_BACK.to_owned(),
                access_hash: None,
                ..model.clone()
            })
            .collect();
        let tenant = store.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        write.insert_many(stuck).exec().await.unwrap();
        write.commit().await.unwrap();
        store.clock().advance(Duration::from_mins(1));
        let (last, _) = store.guest_buys(&[(&pan, 2)], json!({})).await;
        force!(
            store,
            &last,
            STATUS = status::CANCELLED.to_owned(),
            EXPIRES_AT = None,
            STOCK = stock::TO_RELEASE.to_owned(),
        );
        for _ in 0..4 {
            pass(&store, Duration::from_mins(20)).await;
        }
        assert_eq!(store.stock_of(&pan).await, (9, 0, 9));
    })
    .await
    .unwrap();
}

/// Đối tác nói "từ chối" rồi sau đó nói "đã hoàn" (tin tới sai thứ tự): tiền đã ra thật thì sổ không được mất, không thì cửa hàng hoàn lần hai.
#[tokio::test]
async fn hoan_bi_tu_choi_roi_lai_thanh_cong() {
    TestDatabase::run(async |test| {
        let (store, gateway) = slow(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, payment, amount) = paid_online(&store, &gateway, &pan).await;
        store.step(&order, "cancel").await;
        gateway.refuses.store(true, Ordering::SeqCst);
        let uri = format!("/orders/{}/refunds", id(&order));
        let body = json!({"key": "1", "amount_minor": amount, "payment_id": payment});
        let refund = ok(&store, "boss", "POST", &uri, Some(body)).await;
        assert_eq!(refund["status"], "failed");
        let orders = store.api::<dyn Orders>().unwrap();
        let outcome = RefundOutcome::Refunded { reference: "R1".to_owned() };
        let told = orders
            .refund_result(&store.default_tenant(), "slowpay", uuid(&id(&refund)), outcome)
            .await;
        let seen = store.seen(&order).await;
        assert!(
            told.is_err() || minor(&seen["amounts"], "refund_due_minor") == 0,
            "tin 'đã hoàn' bị bỏ qua lặng lẽ: {}",
            seen["amounts"]
        );
    })
    .await
    .unwrap();
}

/// Chuỗi, ngày lạ ở endpoint không cần đăng nhập và ở bộ lọc: không bao giờ là lỗi máy chủ, trên cả hai database.
#[tokio::test]
async fn chuoi_va_ngay_la() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.guest_buys(&[(&pan, 1)], json!({})).await;
        let mut bad = Vec::new();
        for number in ["\u{0}", "DH\u{0}", "\u{fffe}", "İ", "' OR 1=1 --"] {
            let body = json!({"number": number, "access_key": "\u{0}x"});
            let (status, answer) = call(&store, "", "POST", "/orders/guest/view", Some(body)).await;
            if status.is_server_error() {
                bad.push(format!("guest/view {number:?}: {answer}"));
            }
        }
        for uri in [
            "/orders?number=%00",
            "/orders?from=0000-01-01T00:00:00Z",
            "/orders?from=-9999-01-02T00:00:00Z",
            "/orders?to=9999-12-31T23:59:59Z",
            "/orders?from=9999-12-31T23:59:59Z",
            "/orders?to=1000-01-01T00:00:00Z",
            "/kernel/find?q=DH%002612200001",
            "/orders/export/orders?number=%00",
        ] {
            let request = store.get(&format!("/api/v1{uri}")).token("boss").send().await.unwrap();
            if request.status_code().is_server_error() {
                bad.push(format!("{uri}: {}", request.text()));
            }
        }
        for (field, value) in [
            ("shipping_method", json!("\u{0}")),
            ("payment_method", json!("\u{0}")),
            ("discount_codes", json!(["\u{0}"])),
            (
                "address",
                json!({"province_code": "\u{0}", "commune_code": "\u{0}", "line": "\u{0}"}),
            ),
            ("address", json!({"saved_id": Uuid::nil()})),
            ("expected_total_minor", json!(i64::MIN)),
            ("name", json!("\u{0}")),
            ("locale", json!("\u{0}")),
        ] {
            let cart = store.guest_cart(&[(&pan, 1)]).await;
            let mut body = store.order("la", 138_000);
            body["cart_key"] = json!(cart);
            body[field] = value;
            let (status, answer) = call(&store, "", "POST", "/orders/checkout", Some(body)).await;
            if status.is_server_error() {
                bad.push(format!("checkout {field}: {answer}"));
            }
        }
        assert_eq!(bad, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Hết hạn giữ chứng từ thì MỌI dữ liệu cá nhân tự bỏ: kể cả của người ghi tên là "—", kể cả tên người nhân viên gõ vào ghi chú tiền và ghi chú huỷ.
#[tokio::test]
async fn het_han_thi_khong_con_sot_gi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let dash = json!({"name": "—", "payment_method": "bank_transfer"});
        let (order, _) = store.guest_buys(&[(&pan, 1)], dash).await;
        let other = json!({"payment_method": "bank_transfer"});
        let (noted, _) = store.guest_buys(&[(&pan, 1)], other).await;
        let uri = format!("/orders/{}", id(&noted));
        let pay = json!({"key": "1", "method": "bank_transfer", "amount_minor": 1_000, "reference": "GD1", "note": "Ada Example chuyển từ số 0912345678"});
        ok(&store, "boss", "POST", &format!("{uri}/payments"), Some(pay)).await;
        let why = json!({"reason": "buyer_asked", "note": "Ada Example gọi từ 0912345678"});
        ok(&store, "boss", "POST", &format!("{uri}/cancel"), Some(why)).await;
        store.step(&order, "cancel").await;
        pass(&store, Duration::from_days(12 * 366)).await;
        let mut left = Vec::new();
        let gone = row(&store, &order).await;
        if gone.buyer_email.is_some() || gone.address_line.as_deref() == Some("12 Trang Tien") {
            left.push("đơn của người tên —");
        }
        let seen = store.seen(&noted).await;
        if seen["payments"].to_string().contains("Ada") {
            left.push("ghi chú của khoản tiền");
        }
        let (_, history) = call(&store, "boss", "GET", &format!("{uri}/history"), None).await;
        if history.to_string().contains("Ada") {
            left.push("ghi chú huỷ đơn trong lịch sử");
        }
        assert_eq!(left, Vec::<&str>::new());
    })
    .await
    .unwrap();
}

/// Hồ sơ khách đã gộp: yêu cầu xoá theo hồ sơ còn lại phải chạm tới đơn mang ID của hồ sơ cũ.
#[tokio::test]
async fn xoa_theo_ho_so_da_gop() {
    TestDatabase::run(async |test| {
        let all: Vec<&str> = everything().into_iter().chain(["customers.merge"]).collect();
        let app = people(builder(test)).user("chief", 0xc41ef, &all).build().await.unwrap();
        let store = stock_up(app).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let mut ids = Vec::new();
        for (name, email) in [("Cũ", "cu@example.com"), ("Mới", "moi@example.com")] {
            let body = json!({"org_id": root(&store).as_uuid(), "name": name, "email": email});
            ids.push(id(&ok(&store, "boss", "POST", "/customers", Some(body)).await));
        }
        let body = json!({"key": "1", "org_id": root(&store).as_uuid(), "customer_id": ids[0], "payment_method": "cod",
            "lines": [{"variant_id": pan, "quantity": 1}], "shipping_method": store.pickup});
        let order = ok(&store, "boss", "POST", "/orders", Some(body)).await;
        store.step(&order, "cancel").await;
        let body = json!({"source_id": ids[0], "source_version": "*"});
        ok(&store, "chief", "POST", &format!("/customers/{}/merge", ids[1]), Some(body)).await;
        drain(&store).await;
        let subject = Subject::Contact(uuid(&ids[1]));
        let tenant = store.default_tenant();
        store.modules().personal_data().subjects().erase(&tenant, &subject).await.unwrap();
        assert_eq!(row(&store, &order).await.buyer_email, None);
    })
    .await
    .unwrap();
}

/// Endpoint đóng đơn nói "nothing to give back": còn nợ tiền hoàn thì không đóng được.
#[tokio::test]
async fn con_no_tien_hoan_thi_khong_dong_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        store.pays(&order, 138_000).await;
        let part = order["lines"][0]["parts"][0]["id"].clone();
        let body = json!({"order_id": id(&order), "key": "1", "reason": "damaged", "lines": [{"part_id": part, "quantity": 1}]});
        let back = ok(&store, "boss", "POST", "/orders/returns", Some(body)).await;
        let uri = format!("/orders/returns/{}/receive", id(&back));
        ok(&store, "boss", "POST", &uri, Some(json!({}))).await;
        let uri = format!("/orders/{}/complete", id(&order));
        let (status, answer) = call(&store, "boss", "POST", &uri, None).await;
        assert_eq!(status.as_u16(), 409, "{answer}");
    })
    .await
    .unwrap();
}

/// Hai thẻ trình duyệt, cùng một giỏ, hai khoá khác nhau, bấm đặt cùng lúc: giỏ chỉ được mua một lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mot_gio_hai_khoa_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 99).await;
        let mut won = Vec::new();
        for round in 0..6 {
            let cart = store.guest_cart(&[(&pan, 1)]).await;
            let command = |tab: i32| {
                let mut order = store.order(&format!("{round}-{tab}"), 138_000);
                order["cart_key"] = json!(cart);
                ("", "POST", "/orders/checkout".to_owned(), Some(order))
            };
            let answers = at_once(&store, vec![command(1), command(2)]).await;
            won.push(answers.iter().filter(|one| one.0 == 200).count());
        }
        assert_eq!(won, [1; 6]);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Số giả ngẫu nhiên lặp lại được.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, below: u64) -> i64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963);
        i64::try_from((self.0 >> 33) % below).unwrap()
    }
}

/// Combo ba mức thuế, giá sỉ chưa thuế, giảm nhiều lần, phí giao, chốt thuế qua năm mới, trả hàng nhiều đợt tới hết: không lệch đồng nào ở bất kỳ bước nào.
#[tokio::test]
async fn don_ngau_nhien_tu_dat_toi_tra_het() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 33_333, 9_000).await;
        let b = store.taxed_goods("B", 54_001, Some("vat.standard"), 9_000).await;
        let c = store.taxed_goods("C", 7_777, Some("vat.not_subject"), 9_000).await;
        let d = store.taxed_goods("D", 11_111, None, 9_000).await;
        let body = json!({"kind": "bundle", "tax_category": "vat.standard", "translations": [{"locale": "vi", "name": "Bộ"}],
            "variants": [{"sku": "BO", "price": {"amount_minor": 120_007}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let set = id(&made["variants"][0]);
        let inside = json!({"components": [{"variant_id": a, "quantity": 1}, {"variant_id": b, "quantity": 2}, {"variant_id": c, "quantity": 3}]});
        let uri = format!("/catalog/products/{}", id(&made));
        ok(&store, "boss", "PUT", &format!("{uri}/variants/{set}/components"), Some(inside)).await;
        ok(&store, "boss", "POST", &format!("{uri}/put-on-sale"), None).await;
        // `lan` là khách sỉ, giá chưa thuế; giá của B sát giá niêm yết để chạm trần.
        let at_root = root(&store).as_uuid();
        let list = json!({"name": "Sỉ", "org_id": at_root});
        let list = ok(&store, "boss", "POST", "/catalog/price-lists", Some(list)).await;
        let price = json!({"price_list_id": list["id"], "tax_included": false, "items": [
            {"variant_id": a, "amount_minor": 27_777}, {"variant_id": b, "amount_minor": 49_092}, {"variant_id": set, "amount_minor": 100_003}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(price)).await;
        let group = json!({"name": "Sỉ", "price_list_id": list["id"], "org_id": at_root});
        let group = ok(&store, "boss", "POST", "/customers/groups", Some(group)).await;
        let me = json!({"name": "Lan Example", "email": "lan@example.com", "phone": "0912345678"});
        let me = ok(&store, "lan", "PATCH", "/customers/me", Some(me)).await;
        let uri = format!("/customers/groups/{}/members", id(&group));
        ok(&store, "boss", "POST", &uri, Some(json!({"add": [me["id"]]}))).await;

        let public = |variant: &str| match variant {
            one if one == a => 33_333,
            one if one == b => 54_001,
            one if one == c => 7_777,
            one if one == d => 11_111,
            _ => 120_007,
        };
        store.clock().set(at("2026-12-31T10:00:00Z"));
        let mut dice = Dice(20_261_226);
        let mut orders = Vec::new();
        for round in 0..14 {
            let mut lines: Vec<(&str, i64)> = Vec::new();
            for variant in [&a, &b, &c, &d, &set] {
                if dice.roll(3) > 0 || (lines.is_empty() && variant == &set) {
                    lines.push((variant, 1 + dice.roll(7)));
                }
            }
            let order = match round % 2 {
                0 => store.buys("lan", &lines, json!({})).await,
                _ => store.guest_buys(&lines, json!({})).await.0,
            };
            for line in order["lines"].as_array().unwrap() {
                let most = public(line["variant_id"].as_str().unwrap()) * minor(line, "quantity");
                assert!(minor(line, "total_minor") <= most, "cao hơn giá niêm yết: {line}");
            }
            let uri = format!("/orders/{}/lower-price", id(&order));
            let mut total = minor(&order["amounts"], "total_minor");
            for _ in 0..dice.roll(4) {
                let less = match dice.roll(3) {
                    0 => json!({"discount": {"percent": format!("{}.{}", dice.roll(30), 1 + dice.roll(9)), "label": "x"}}),
                    1 => json!({"discount": {"amount_minor": 1 + dice.roll(40_000), "label": "x"}, "shipping_fee_minor": 0}),
                    _ => json!({"discount": {"amount_minor": 1 + dice.roll(7), "label": "x"}}),
                };
                let after = minor(&ok(&store, "boss", "POST", &uri, Some(less)).await, "total_minor");
                assert!(after <= total);
                total = after;
            }
            store.steps(&order, &["confirm", "ship"]).await;
            orders.push((order, total));
        }
        audit(&store).await;
        for (round, (order, total)) in orders.iter().enumerate() {
            if round == 7 {
                store.clock().set(at("2026-12-31T17:00:01Z"));
            }
            store.step(order, "deliver").await;
            if *total > 0 {
                store.pays(order, *total).await;
            }
            let seen = store.seen(order).await;
            assert_eq!(minor(&seen["amounts"], "total_minor"), *total, "chốt thuế không đổi tổng");
            let new_year = round >= 7;
            let lines = seen["lines"].as_array().unwrap();
            for part in lines.iter().flat_map(|line| line["parts"].as_array().unwrap()) {
                let rate = match part["sku"].as_str().unwrap() {
                    "A" if new_year => "10%",
                    "A" => "8%",
                    "B" => "10%",
                    "C" => "not_subject",
                    _ => "",
                };
                assert_eq!(part["tax_rate"], rate, "{part}");
            }
            // Trả từng đợt ngẫu nhiên tới hết; đợt cuối trả cả phí giao.
            let parts = lines.iter().flat_map(|line| line["parts"].as_array().unwrap());
            let mut left: Vec<(String, i64)> =
                parts.map(|part| (id(part), minor(part, "quantity"))).collect();
            let mut key = 0;
            while left.iter().any(|(_, count)| *count > 0) {
                key += 1;
                let mut wanted = Vec::new();
                for (part, count) in left.iter_mut().filter(|(_, count)| *count > 0) {
                    let take = if key > 4 { *count } else { dice.roll(u64::try_from(*count).unwrap() + 1) };
                    if take > 0 {
                        wanted.push(json!({"part_id": part, "quantity": take}));
                        *count -= take;
                    }
                }
                if wanted.is_empty() {
                    continue;
                }
                let last = left.iter().all(|(_, count)| *count == 0);
                let body = json!({"order_id": id(order), "key": format!("{key}"), "reason": "damaged", "lines": wanted});
                let back = ok(&store, "boss", "POST", "/orders/returns", Some(body)).await;
                let uri = format!("/orders/returns/{}/receive", id(&back));
                ok(&store, "boss", "POST", &uri, Some(json!({"refund_shipping": last}))).await;
                let due = minor(&store.seen(order).await["amounts"], "refund_due_minor");
                if due > 0 {
                    let body = json!({"key": format!("h{key}"), "method": "cod", "amount_minor": due});
                    ok(&store, "boss", "POST", &format!("/orders/{}/refunds", id(order)), Some(body)).await;
                }
            }
            let seen = store.seen(order).await;
            let amounts = &seen["amounts"];
            assert_eq!((minor(amounts, "returned_minor"), minor(amounts, "refunded_minor")), (*total, *total), "{amounts}");
            let tax: i64 = seen["returns"].as_array().unwrap().iter().map(|one| minor(one, "tax_minor")).sum();
            assert_eq!(tax, minor(amounts, "tax_minor"), "thuế trả lại cộng đúng thuế đã bán");
        }
        audit(&store).await;
        for variant in [&a, &b, &c, &d] {
            assert_eq!(store.stock_of(variant).await, (9_000, 0, 9_000));
        }
    })
    .await
    .unwrap();
}

/// Nhận hàng, rút, từ chối, duyệt, xin thêm, hoàn tay, hoàn theo lần trả tiền cùng lúc: số hàng, số tiền không bao giờ quá.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tra_hang_va_hoan_tien_moi_duong_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 99).await;
        for _ in 0..8 {
            let order = store.buys("lan", &[(&pan, 3)], json!({})).await;
            let uri = format!("/orders/{}", id(&order));
            store.steps(&order, &["confirm", "ship", "deliver"]).await;
            let payment = id(&store.pays(&order, 354_000).await);
            let part = order["lines"][0]["parts"][0]["id"].clone();
            let ask = |key: &str| json!({"order_id": id(&order), "key": key, "reason": "damaged", "lines": [{"part_id": part, "quantity": 2}]});
            let back = id(&ok(&store, "boss", "POST", "/orders/returns", Some(ask("1"))).await);
            let at_return = format!("/orders/returns/{back}");
            let refund = |key: &str, from: Option<&str>| {
                let body = json!({"key": key, "method": "cod", "amount_minor": 216_000, "payment_id": from});
                post(format!("{uri}/refunds"), body)
            };
            let mine = format!("/orders/me/{}/returns/{back}/withdraw", id(&order));
            let commands = vec![
                post(format!("{at_return}/receive"), json!({"refund_shipping": true})),
                ("lan", "POST", mine, None),
                post(format!("{at_return}/reject"), json!({"answer": "Không"})),
                post(format!("{at_return}/approve"), json!({})),
                post("/orders/returns", ask("2")),
                post(format!("{at_return}/receive"), json!({})),
                refund("a", None),
                refund("b", Some(&payment)),
                refund("c", None),
                post(format!("{uri}/complete"), json!({})),
            ];
            let answers = at_once(&store, commands).await;
            let codes: Vec<u16> = answers.iter().map(|one| one.0).collect();
            drain(&store).await;
            let seen = store.seen(&order).await;
            let received = seen["returns"][0]["status"] == "received";
            assert_eq!(codes[0] == 200 || codes[5] == 200, received, "{answers:?}");
            assert!(!(received && codes[2] == 200), "{answers:?}");
            let refunds = [6, 7, 8].into_iter().filter(|at| codes[*at] == 200).count();
            assert!(refunds <= usize::from(received), "{answers:?}");
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mọi lệnh chạm tới kho và tiền của một đơn, cùng lúc với job hết hạn và job đối soát: xong rồi thì đơn và kho nói cùng một điều.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moi_lenh_cung_luc_voi_job() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 30).await;
        for round in 0..10 {
            let change = json!({"payment_method": "bank_transfer"});
            let order = store.buys("lan", &[(&pan, 2)], change).await;
            let uri = format!("/orders/{}", id(&order));
            let transfer = json!({"key": "1", "method": "bank_transfer", "amount_minor": 246_000, "reference": "GD1"});
            store.clock().advance(Duration::from_hours(24) + Duration::from_mins(2));
            let until = json!({"until": store.clock().now() + Duration::from_hours(5)});
            let jobs = {
                let (store, clock) = (store.clone(), store.clock().clone());
                tokio::spawn(async move { clock.run(async { store.run_jobs().await.unwrap() }).await })
            };
            let mut commands = vec![
                post(format!("{uri}/extend"), until),
                post(format!("{uri}/payments"), transfer),
                post(format!("{uri}/confirm"), json!({})),
                post(format!("{uri}/ship"), json!({})),
                post(format!("{uri}/lower-price"), json!({"shipping_fee_minor": 0})),
                post(format!("{uri}/hold-goods"), json!({})),
                post(format!("{uri}/ship"), json!({})),
            ];
            if round % 2 == 0 {
                let mine = format!("/orders/me/{}/cancel", id(&order));
                commands.push(("lan", "POST", mine, Some(json!({"reason": "other"}))));
            }
            let answers = at_once(&store, commands).await;
            jobs.await.unwrap();
            pass(&store, Duration::from_mins(20)).await;
            let after = row(&store, &order).await;
            assert!(!after.stock.starts_with("to_"), "{after:?} {answers:?}");
            if after.paid_minor > 0 && after.status != status::CANCELLED {
                assert_eq!(after.expires_at, None, "{after:?}");
            }
            // Đơn đã trả mà hàng để thêm một ngày thì vẫn đang giữ.
            pass(&store, Duration::from_hours(24)).await;
            audit(&store).await;
        }
    })
    .await
    .unwrap();
}

/// "Most of the PRODUCT in one order": mua lẻ tới trần rồi mua thêm chính món đó trong combo thì vẫn là quá trần.
#[tokio::test]
async fn tran_moi_don_tinh_ca_mon_trong_combo() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let body = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Bộ"}],
            "variants": [{"sku": "BO", "price": {"amount_minor": 200_000}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let set = id(&made["variants"][0]);
        let uri = format!("/catalog/products/{}", id(&made));
        let inside = json!({"components": [{"variant_id": pan, "quantity": 2}]});
        ok(&store, "boss", "PUT", &format!("{uri}/variants/{set}/components"), Some(inside)).await;
        ok(&store, "boss", "POST", &format!("{uri}/put-on-sale"), None).await;
        let rule = json!({"kind": "max_per_order", "quantity": 2, "reason": "Quy định", "effective_from": "2020-01-01"});
        ok(&store, "boss", "POST", "/catalog/rules", Some(rule)).await;
        drain(&store).await;
        let quote = async |lines: &[(&str, i64)]| {
            let cart = store.guest_cart(lines).await;
            let body = Some(json!({"cart_key": cart}));
            let quote = ok(&store, "", "POST", "/orders/checkout/quote", body).await;
            let lines = quote["lines"].as_array().unwrap().iter();
            lines.map(|line| line["problem"].clone()).collect::<Vec<_>>()
        };
        let (fine, many) = (Value::Null, json!("too_many"));
        assert_eq!(quote(&[(&pan, 2)]).await, std::slice::from_ref(&fine));
        assert_eq!(quote(&[(&pan, 3)]).await, std::slice::from_ref(&many));
        assert_eq!(quote(&[(&set, 1)]).await, [fine]);
        let both = quote(&[(&pan, 2), (&set, 1)]).await;
        assert!(both.contains(&many), "bốn chảo trong một đơn, trần là hai: {both:?}");
    })
    .await
    .unwrap();
}
