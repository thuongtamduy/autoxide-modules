//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL. Chạy trên cả hai — `./check.sh` làm việc đó.
//!
//! `TestApp` dựng module như server cùng `content`, `catalog`, `customers`, `inventory` THẬT; chỉ danh mục hành chính, hộp thư và hộp thông báo là giả. Mọi thứ đi qua REST, MCP và
//! trait thật. [`audit`] soát lại mọi đồng của mọi đơn và đối chiếu với kho; gọi nó ở cuối mọi kịch bản.

mod buying;
mod carrier;
mod carts;
mod delivered;
mod files;
mod gateway;
mod isolation;
mod journeys;
mod late;
mod life;
mod moderation;
mod money;
mod notices;
mod offers;
mod other_buyers;
mod other_tenants;
mod other_units;
mod overview;
mod plans;
mod plugs;
mod points;
mod points_versions;
mod privacy;
mod races;
mod random;
mod recovery;
mod relocation;
mod returns;
mod reversals;
mod review;
mod review2;
mod review3;
mod review4;
mod review5;
mod review5_split;
mod review5_stock;
mod review6;
mod review7;
mod review9;
mod serials;
mod settings;
mod splitting;
mod staff;
mod tables;
mod taxes;
mod tools;
mod totals;

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_address::api::testing::FakeAdministrativeUnits;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::mail::Mailer;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_notifications::api::{Notification, NotificationKind, Notifier, Outcome, Recipient};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakeMailer, TestApp, TestAppBuilder, TestDatabase};
use inventory::api::{HoldKey, HoldStatus, Inventory};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{
    Line, Order, OrderDiscount, Part, Payment, Return, line_kind, payment_kind, payment_state,
    return_status, status, stock,
};

/// Mọi quyền của module.
const ALL: [&str; 12] = [
    "orders.read",
    "orders.write",
    "orders.fulfil",
    "orders.deliveries.backdate",
    "orders.cancel",
    "orders.discount",
    "orders.payments.write",
    "orders.payments.reverse",
    "orders.refund",
    "orders.returns.manage",
    "orders.export",
    "orders.manage",
];
/// Quyền ở module khác để dựng hàng, kho, khách.
const SHOP: [&str; 13] = [
    "catalog.manage",
    "catalog.read",
    "catalog.write",
    "catalog.prices.write",
    "catalog.publish",
    "inventory.read",
    "inventory.write",
    "inventory.manage",
    "customers.read",
    "customers.write",
    "customers.delete",
    "customers.groups.manage",
    "kernel.settings.manage",
];
const BOSS: u128 = 0xb055;
const LAN: u128 = 0x1a;
const MINH: u128 = 0x2b;

fn everything() -> Vec<&'static str> {
    ALL.into_iter().chain(SHOP).collect()
}

/// Hộp thông báo giả mà biết tài khoản nào không có ở khách thuê nào, như module thật.
struct Post {
    inner: Arc<FakeNotifier>,
    unknown: Arc<Unknown>,
}

#[derive(Default)]
struct Unknown(std::sync::Mutex<Vec<(TenantId, Uuid)>>);

#[autoxide_kernel::async_trait]
impl Notifier for Post {
    fn declare(&self, kind: NotificationKind) -> Result<(), Error> {
        self.inner.declare(kind)
    }

    async fn notify(&self, tenant: TenantId, message: Notification) -> Result<Outcome, Error> {
        if let Recipient::User(user) = message.recipient
            && self.unknown.0.lock().unwrap().contains(&(tenant, user))
        {
            return Err(Error::not_found(crate::notice::NOBODY, "No such user."));
        }
        self.inner.notify(tenant, message).await
    }
}

/// Module này cùng mọi thứ nó cần. Chưa có người dùng nào.
fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    depended(TestApp::builder(test)).module(crate::module())
}

/// Thứ module cần, dạng giả, và mọi module nó đứng trên.
fn depended(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    let (notifier, mailer) = (Arc::new(FakeNotifier::new()), Arc::new(FakeMailer::new()));
    let unknown = Arc::new(Unknown::default());
    let post = Post { inner: notifier.clone(), unknown: unknown.clone() };
    builder
        .provide::<dyn AdministrativeUnits>(Arc::new(FakeAdministrativeUnits::sample()))
        .provide::<dyn Notifier>(Arc::new(post))
        .provide::<Unknown>(unknown)
        .provide::<FakeNotifier>(notifier)
        .provide::<dyn Mailer>(mailer.clone())
        .provide::<FakeMailer>(mailer)
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(content::module())
        .module(::catalog::module())
        .module(::customers::module())
        .module(::inventory::module())
}

/// `boss`: mọi quyền; `lan`, `minh`: người mua, chỉ đăng nhập; `clerk`: đọc và nhập đơn; `nobody`: không quyền nào của module.
fn people(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    builder
        .user("boss", BOSS, &everything())
        .user("clerk", 0xc1e, &["orders.read", "orders.write"])
        .user("nobody", 0x0b0, &["catalog.read"])
        .user("lan", LAN, &[])
        .user("minh", MINH, &[])
}

fn at(raw: &str) -> Timestamp {
    Timestamp::parse_rfc3339(raw).unwrap()
}

/// Cửa hàng mở cửa ngày 20/12/2026 (thuế 8% còn hiệu lực): một kho, giao tiêu chuẩn 30.000 đ, nhận tại cửa hàng, có tài khoản nhận chuyển khoản.
struct Store {
    app: TestApp,
    house: String,
    delivery: String,
    pickup: String,
}

async fn store(test: &TestDatabase) -> Store {
    stock_up(people(builder(test)).build().await.unwrap()).await
}

/// Dựng kho, cách giao, cài đặt trên một app đã có `boss`.
async fn stock_up(app: TestApp) -> Store {
    let root = root(&app).as_uuid();
    stock_up_at(app, root).await
}

/// Dựng cửa hàng ở nút `root`, khách của `boss`.
async fn stock_up_at(app: TestApp, root: Uuid) -> Store {
    app.clock().set(at("2026-12-20T03:00:00Z"));
    let body = json!({"code": "K1", "name": "Kho 1", "org_id": root});
    let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(body)).await);
    let method = |name: &str, fee: i64, pickup: bool| {
        Some(json!({"org_id": root, "method": {"name": name, "fee_minor": fee, "pickup": pickup}}))
    };
    let uri = "/orders/shipping-methods";
    let delivery =
        id(&ok(&app, "boss", "POST", uri, method("Giao tiêu chuẩn", 30_000, false)).await);
    let pickup = id(&ok(&app, "boss", "POST", uri, method("Nhận tại cửa hàng", 0, true)).await);
    let own = json!({"bank_instructions": "NGAN HANG VI DU, 0000 0000, CUA HANG VI DU"});
    ok(&app, "boss", "PUT", &format!("/orders/settings/{root}"), Some(own)).await;
    Store { app, house, delivery, pickup }
}

impl std::ops::Deref for Store {
    type Target = TestApp;

    fn deref(&self) -> &TestApp {
        &self.app
    }
}

/// Gọi `/api/v1<uri>`; `who` rỗng: không đăng nhập; `If-Match: <version>` (`*`: phiên bản nào cũng được).
async fn call_at(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    version: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let version = if version == "*" { "*".to_owned() } else { format!("\"{version}\"") };
    let method = Method::from_name(method).unwrap();
    let mut request = app
        .request(method, &format!("/api/v1{uri}"))
        .header("accept-language", "vi")
        .header("if-match", &version);
    if !who.is_empty() {
        request = request.token(who);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

async fn call(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    call_at(app, who, method, uri, "*", body).await
}

/// Lệnh phải thành công; trả `data`.
async fn ok(app: &TestApp, who: &str, method: &str, uri: &str, body: Option<Value>) -> Value {
    let (status, answer) = call(app, who, method, uri, body).await;
    assert!(status.is_success(), "{who} {method} {uri}: {status} {answer}");
    answer["data"].clone()
}

/// Lệnh phải hỏng với mã HTTP và mã lỗi này; trả cả thân lỗi.
async fn refused(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
    expected: (u16, &str),
) -> Value {
    let (status, answer) = call(app, who, method, uri, body).await;
    let code = answer["code"].as_str().unwrap_or_default();
    assert_eq!((status.as_u16(), code), expected, "{who} {method} {uri}: {answer}");
    answer
}

/// `trường:mã` của mọi lỗi đầu vào.
fn problems(answer: &Value) -> Vec<String> {
    let errors = answer["errors"].as_array().unwrap_or_else(|| panic!("{answer}")).iter();
    errors
        .map(|e| format!("{}:{}", e["field"].as_str().unwrap(), e["code"].as_str().unwrap()))
        .collect()
}

fn id(value: &Value) -> String {
    text(&value["id"])
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a text: {value}")).to_owned()
}

fn uuid(value: &str) -> Uuid {
    Uuid::parse_str(value).unwrap()
}

fn root(app: &TestApp) -> OrgId {
    root_of(app.default_tenant().id())
}

/// Hàng một biến thể giá `price` đang bán ở nút `org`; trả ID biến thể.
async fn goods_at(
    app: &TestApp,
    sku: &str,
    price: i64,
    tax: Option<&str>,
    org: Option<OrgId>,
    kind: &str,
) -> String {
    let body = json!({
        "kind": kind,
        "org_id": org.map(|org| org.as_uuid()),
        "tax_category": tax,
        "translations": [{"locale": "vi", "name": format!("Hàng {sku}"), "unit": "cái"}],
        "variants": [{"sku": sku, "price": {"amount_minor": price}}],
    });
    let made = ok(app, "boss", "POST", "/catalog/products", Some(body)).await;
    ok(app, "boss", "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
    id(&made["variants"][0])
}

impl Store {
    /// Hàng thật chịu thuế 10% đang được giảm còn 8%, có sẵn `count` cái trong kho.
    async fn goods(&self, sku: &str, price: i64, count: i64) -> String {
        self.taxed_goods(sku, price, Some("vat.standard_reducible"), count).await
    }

    async fn taxed_goods(&self, sku: &str, price: i64, tax: Option<&str>, count: i64) -> String {
        let variant = goods_at(self, sku, price, tax, None, "physical").await;
        self.receive(&variant, count).await;
        variant
    }

    async fn receive(&self, variant: &str, count: i64) {
        if count > 0 {
            let body = json!({"warehouse_id": self.house, "kind": "receipt", "reason": "purchase",
                "lines": [{"variant_id": variant, "quantity": count}]});
            ok(self, "boss", "POST", "/inventory/movements", Some(body)).await;
        }
    }

    /// (có sẵn, đang giữ, bán được) trong kho.
    async fn stock_of(&self, variant: &str) -> (i64, i64, i64) {
        let uri = format!("/inventory/warehouses/{}/stock/{variant}", self.house);
        let row = ok(self, "boss", "GET", &uri, None).await;
        let number = |name: &str| row[name].as_i64().unwrap();
        (number("on_hand"), number("reserved"), number("available"))
    }

    /// Lệnh đặt hàng giao tận nơi, trả tiền khi nhận.
    fn order(&self, key: &str, total: i64) -> Value {
        json!({
            "checkout_key": key,
            "expected_total_minor": total,
            "name": "Ada Example",
            "email": "ada@example.com",
            "phone": "0912 345 678",
            "address": {"province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"},
            "shipping_method": self.delivery,
            "payment_method": "cod",
        })
    }

    /// Khách vãng lai mua `lines`, giao tận nơi. Trả (đơn, mã mở đơn).
    async fn guest_buys(&self, lines: &[(&str, i64)], change: Value) -> (Value, String) {
        let cart = self.guest_cart(lines).await;
        let placed = self.checks_out("", Some(&cart), change).await;
        (placed["order"].clone(), text(&placed["access_key"]))
    }

    /// Người đang đăng nhập `who` mua `lines`, giao tận nơi.
    async fn buys(&self, who: &str, lines: &[(&str, i64)], change: Value) -> Value {
        for (variant, count) in lines {
            let body = json!({"variant_id": variant, "quantity": count});
            ok(self, who, "POST", "/orders/cart/lines", Some(body)).await;
        }
        self.checks_out(who, None, change).await["order"].clone()
    }

    async fn guest_cart(&self, lines: &[(&str, i64)]) -> String {
        let mut key: Option<String> = None;
        for (variant, count) in lines {
            let body = json!({"cart_key": key, "variant_id": variant, "quantity": count});
            let cart = ok(self, "", "POST", "/orders/cart/lines", Some(body)).await;
            key = key.or_else(|| cart["cart_key"].as_str().map(str::to_owned));
        }
        key.unwrap()
    }

    /// Xem trước rồi đặt đúng tổng đã thấy. `change` đè lên lệnh đặt.
    async fn checks_out(&self, who: &str, cart: Option<&str>, change: Value) -> Value {
        let mut order = self.order(&format!("k-{}", Uuid::now_v7()), 0);
        order["cart_key"] = json!(cart);
        merge(&mut order, change);
        let quote = json!({"cart_key": cart, "address": order["address"], "shipping_method": order["shipping_method"],
            "discount_codes": order["discount_codes"]});
        let quote = ok(self, who, "POST", "/orders/checkout/quote", Some(quote)).await;
        order["expected_total_minor"] = quote["total_minor"].clone();
        ok(self, who, "POST", "/orders/checkout", Some(order)).await
    }

    /// Đơn như nhân viên thấy.
    async fn seen(&self, order: &Value) -> Value {
        ok(self, "boss", "GET", &format!("/orders/{}", id(order)), None).await
    }

    /// Một bước của đơn do `boss` làm; trả trạng thái mới của đơn.
    async fn step(&self, order: &Value, what: &str) -> Value {
        let body = match what {
            // Đơn tự đến lấy thì không có bên giao hàng nào.
            "ship" if order["pickup"] == true => Some(json!({})),
            "ship" => Some(json!({"carrier": "Xe Nhanh", "tracking_code": "XN1"})),
            "cancel" => Some(json!({"reason": "buyer_asked"})),
            "undeliver" => Some(json!({"restock": true})),
            "deliver" => Some(json!({})),
            _ => None,
        };
        ok(self, "boss", "POST", &format!("/orders/{}/{what}", id(order)), body).await
    }

    async fn steps(&self, order: &Value, all: &[&str]) {
        for what in all {
            self.step(order, what).await;
        }
    }

    /// Ghi `amount` đã nhận bằng chuyển khoản.
    async fn pays(&self, order: &Value, amount: i64) -> Value {
        let body = json!({"key": Uuid::now_v7(), "method": "bank_transfer", "amount_minor": amount, "reference": format!("GD{}", Uuid::now_v7().simple())});
        ok(self, "boss", "POST", &format!("/orders/{}/payments", id(order)), Some(body)).await
    }
}

/// Đè từng trường của `change` lên `body`; `null`: bỏ trường.
fn merge(body: &mut Value, change: Value) {
    for (name, value) in change.as_object().cloned().unwrap_or_default() {
        if value.is_null() {
            body.as_object_mut().unwrap().remove(&name);
        } else {
            body[name] = value;
        }
    }
}

/// Giao mọi event và chạy mọi job tới khi hết việc.
async fn drain(app: &TestApp) {
    for _ in 0..60 {
        if app.run_jobs().await.unwrap() + app.deliver_events().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

/// `time` trôi qua, và mọi việc theo lịch trong khoảng đó đã chạy. Lượt đầu ngày của core rải trong nửa giờ, nên đi thêm một giờ.
async fn pass(app: &TestApp, time: Duration) {
    app.clock().advance(time);
    drain(app).await;
    app.clock().advance(Duration::from_hours(1));
    drain(app).await;
}

fn minor(value: &Value, name: &str) -> i64 {
    value[name].as_i64().unwrap_or_else(|| panic!("{name}: {value}"))
}

/// Mọi bất biến của mọi đơn ở khách `tenant`, đối chiếu với kho. Trả số đơn.
///
/// Dòng = tổng các phần, đơn = tổng các dòng, thuế + chưa thuế = tổng, tiền đã trả / đã hoàn = tổng các khoản, hàng đã trả = tổng các lần nhận lại, khoản giảm cộng lại đúng số đã
/// giảm; đơn nào nói đang giữ hàng thì kho đang giữ đúng chừng đó cho nó, và không lần giữ nào sống mà không có đơn.
async fn audit_tenant(app: &TestApp, tenant: &TenantContext) -> usize {
    let read = tenant.db().read_latest();
    let orders = read.find::<Order>().order_asc(Order::ID).all().await.unwrap();
    let inventory = app.api::<dyn Inventory>().unwrap();
    for order in &orders {
        let lines = read.find::<Line>().filter(Line::ORDER_ID.eq(order.id)).all().await.unwrap();
        let parts = read.find::<Part>().filter(Part::ORDER_ID.eq(order.id)).all().await.unwrap();
        let place = format!("{order:?}\n{lines:#?}\n{parts:#?}");
        for line in &lines {
            let own = || parts.iter().filter(|part| part.line_id == line.id);
            let sums = (
                own().map(|part| part.amount_minor).sum::<i64>(),
                own().map(|part| part.discount_minor).sum::<i64>(),
                own().map(|part| part.net_minor).sum::<i64>(),
                own().map(|part| part.tax_minor).sum::<i64>(),
                own().map(|part| part.total_minor).sum::<i64>(),
            );
            let stored = (
                line.amount_minor,
                line.discount_minor,
                line.net_minor,
                line.tax_minor,
                line.total_minor,
            );
            assert_eq!(sums, stored, "{place}");
        }
        for part in &parts {
            assert_eq!(part.net_minor + part.tax_minor, part.total_minor, "{place}");
            assert_eq!(part.amount_minor - part.discount_minor, part.total_minor, "{place}");
            assert!(part.net_minor >= 0 && part.tax_minor >= 0, "{place}");
            assert!((0..=part.quantity).contains(&part.returned_quantity), "{place}");
        }
        let sum = |pick: fn(&Line) -> i64| lines.iter().map(pick).sum::<i64>();
        let goods = lines.iter().filter(|line| line.kind != line_kind::SHIPPING);
        assert_eq!(goods.map(|line| line.amount_minor).sum::<i64>(), order.goods_minor, "{place}");
        let goods = lines.iter().filter(|line| line.kind != line_kind::SHIPPING);
        let off = goods.map(|line| line.discount_minor).sum::<i64>();
        assert_eq!(off, order.discount_minor, "{place}");
        assert_eq!(sum(|line| line.net_minor), order.net_minor, "{place}");
        assert_eq!(sum(|line| line.tax_minor), order.tax_minor, "{place}");
        assert_eq!(sum(|line| line.total_minor), order.total_minor, "{place}");
        assert_eq!(
            order.goods_minor - order.discount_minor + order.shipping_minor,
            order.total_minor,
            "{place}"
        );
        assert!(order.total_minor <= order.agreed_minor, "{place}");
        let find = read.find::<OrderDiscount>().filter(OrderDiscount::ORDER_ID.eq(order.id));
        let discounts = find.all().await.unwrap();
        let taken = |on_shipping: bool| {
            let own = discounts.iter().filter(|one| one.on_shipping == on_shipping);
            own.map(|one| one.amount_minor).sum::<i64>()
        };
        assert_eq!(taken(false), order.discount_minor, "{place}\n{discounts:#?}");
        let fee = parts.iter().filter(|part| part.kind == line_kind::SHIPPING);
        let fee = fee.map(|part| part.discount_minor).sum::<i64>();
        assert_eq!(taken(true), fee, "{place}\n{discounts:#?}");

        let find = read.find::<Payment>().filter(Payment::ORDER_ID.eq(order.id));
        let payments = find.all().await.unwrap();
        let undone: Vec<Uuid> = payments
            .iter()
            .filter(|row| row.kind == payment_kind::REVERSAL)
            .map(|row| row.payment_id.unwrap())
            .collect();
        let undone = &undone;
        let of = |kind: &'static str| {
            payments.iter().filter(move |row| row.kind == kind && !undone.contains(&row.id))
        };
        let paid = of(payment_kind::PAYMENT).filter(|row| row.status == payment_state::SUCCEEDED);
        assert_eq!(paid.map(|row| row.amount_minor).sum::<i64>(), order.paid_minor, "{place}");
        let back = of(payment_kind::REFUND).filter(|row| row.status != payment_state::FAILED);
        assert_eq!(back.map(|row| row.amount_minor).sum::<i64>(), order.refunded_minor, "{place}");
        let waits = of(payment_kind::REFUND).filter(|row| row.status == payment_state::PENDING);
        let waits = waits.map(|row| row.amount_minor).sum::<i64>();
        assert_eq!(waits, order.refunding_minor, "{place}");
        assert!((0..=order.paid_minor).contains(&order.refunded_minor), "{place}");
        let find = read.find::<Return>().filter(Return::ORDER_ID.eq(order.id));
        let returns = find.filter(Return::STATUS.eq(return_status::RECEIVED.to_owned()));
        let returned = returns.all().await.unwrap();
        let value = returned.iter().map(|row| row.total_minor).sum::<i64>();
        assert_eq!(value, order.returned_minor, "{place}");
        assert!((0..=order.total_minor).contains(&order.returned_minor), "{place}");

        assert_eq!(order.number.is_some(), order.status != status::PLACING, "{place}");
        let mut wanted: BTreeMap<Uuid, i64> = BTreeMap::new();
        for part in parts.iter().filter(|part| part.kind == line_kind::PHYSICAL) {
            *wanted.entry(part.variant_id.unwrap()).or_default() += part.quantity;
        }
        for attempt in 1..=order.hold_attempt {
            let key = format!("{}:{attempt}", order.id);
            let hold = inventory.find_hold(tenant, HoldKey::new("orders", &key)).await.unwrap();
            let state = hold.as_ref().map(|hold| hold.status);
            let expected = match order.stock.as_str() {
                stock::HELD if attempt == order.hold_attempt => Some(HoldStatus::Held),
                stock::COMMITTED | stock::TAKEN_BACK if attempt == order.hold_attempt => {
                    Some(HoldStatus::Committed)
                }
                _ => None,
            };
            match expected {
                Some(expected) => {
                    assert_eq!(state, Some(expected), "{place}");
                    let mut held: BTreeMap<Uuid, i64> = BTreeMap::new();
                    for line in hold.unwrap().lines {
                        *held.entry(line.variant_id).or_default() += line.quantity;
                    }
                    assert_eq!(held, wanted, "{place}");
                }
                None if order.stock == stock::RELEASED => {
                    assert_ne!(state, Some(HoldStatus::Held), "{place}");
                }
                None => {}
            }
        }
    }
    orders.len()
}

/// Như [`audit_tenant`] ở khách mặc định, và mọi hàng kho đang giữ đều thuộc một đơn đang giữ hàng.
async fn audit(store: &Store) -> usize {
    let tenant = store.default_tenant();
    let count = audit_tenant(store, &tenant).await;
    let read = tenant.db().read_latest();
    let open = read.find::<Order>().filter(Order::STOCK.eq(stock::HELD.to_owned()));
    let mut wanted: BTreeMap<Uuid, i64> = BTreeMap::new();
    for order in open.all().await.unwrap() {
        let find = read.find::<Part>().filter(Part::ORDER_ID.eq(order.id));
        let find = find.filter(Part::KIND.eq(line_kind::PHYSICAL.to_owned()));
        for part in find.all().await.unwrap() {
            *wanted.entry(part.variant_id.unwrap()).or_default() += part.quantity;
        }
    }
    let (_, rows) = call(store, "boss", "GET", "/inventory/stock?limit=200", None).await;
    for row in rows["data"].as_array().unwrap() {
        let variant = uuid(row["variant_id"].as_str().unwrap());
        let held = wanted.remove(&variant).unwrap_or_default();
        assert_eq!(minor(row, "reserved"), held, "kho giữ khác với các đơn: {row}");
        assert!(minor(row, "on_hand") >= 0, "{row}");
    }
    assert!(wanted.is_empty(), "{wanted:?}");
    count
}

/// Cây tổ chức: gốc → A → A1; gốc → B.
struct Tree {
    root: OrgId,
    a: OrgId,
    b: OrgId,
    a1: OrgId,
}

impl Tree {
    fn planned() -> Tree {
        let unit = || OrgId::from_uuid(Uuid::now_v7());
        Tree { root: unit(), a: unit(), b: unit(), a1: unit() }
    }

    async fn plant(mut self, tenant: &TenantContext) -> Tree {
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        self.root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), self.a, self.root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), self.b, self.root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), self.a1, self.a, 8).await.unwrap();
        write.commit().await.unwrap();
        self
    }
}
