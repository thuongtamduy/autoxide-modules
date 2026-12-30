//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL. Chạy trên cả hai — `./check.sh` làm việc đó.
//!
//! `TestApp` dựng module như server cùng `content`, `catalog`, `customers`, `inventory`, `orders` THẬT; chỉ danh mục hành chính, hộp thư và hộp thông báo là giả. Đơn hàng đi qua REST
//! của `orders`, nên phần cắm vào được thử như lúc chạy thật. [`audit`] soát lại mọi con số đếm; gọi nó ở cuối mọi kịch bản.

mod answers;
mod baskets;
mod between;
mod buyable;
mod buyers;
mod buying;
mod claims;
mod codes;
mod costs;
mod crumbs;
mod doors;
mod engine;
mod erasing;
mod files;
mod first;
mod guessing;
mod holding;
mod isolation;
mod laden;
mod law;
mod levels;
mod lost;
mod loyal;
mod loyal_goods;
mod loyal_prices;
mod loyal_random;
mod matching;
mod minima;
mod moderation;
mod module_off;
mod money;
mod moved_units;
mod notices;
mod overview;
mod privacy;
mod programs;
mod races;
mod recount;
mod restricted;
mod rights;
mod sets;
mod settling;
mod shop;
mod stacks;
mod stress;
mod tables;
mod tools;
mod twice;
mod typing;
mod unfiltered;
mod units;
mod wander_levels;
mod wander_uses;
mod working;

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use autoxide_address::api::AdministrativeUnits;
use autoxide_address::api::testing::FakeAdministrativeUnits;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::mail::Mailer;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::Notifier;
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakeMailer, TestApp, TestAppBuilder, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{Code, Program, Use, UsedOrder, use_status};
use crate::service::PromotionService;

/// Mọi quyền của module.
const ALL: [&str; 6] = [
    "promotions.read",
    "promotions.write",
    "promotions.publish",
    "promotions.codes.read",
    "promotions.codes.manage",
    "promotions.manage",
];
/// Quyền ở module khác để dựng hàng, kho, khách, đơn.
const SHOP: [&str; 26] = [
    "catalog.manage",
    "catalog.read",
    "catalog.write",
    "catalog.prices.write",
    "catalog.publish",
    "inventory.read",
    "inventory.write",
    "inventory.manage",
    "inventory.costs.manage",
    "inventory.costs.read",
    "customers.read",
    "customers.write",
    "customers.groups.manage",
    "customers.merge",
    "customers.delete",
    "kernel.settings.manage",
    "orders.read",
    "orders.write",
    "orders.fulfil",
    "orders.cancel",
    "orders.discount",
    "orders.payments.write",
    "orders.refund",
    "orders.returns.manage",
    "orders.manage",
    "orders.export",
];
const BOSS: u128 = 0xb055;
const LAN: u128 = 0x1a;
const MINH: u128 = 0x2b;

fn everything() -> Vec<&'static str> {
    ALL.into_iter().chain(SHOP).collect()
}

/// Service của app vừa dựng: cửa vào những chỗ REST không tới được.
#[derive(Default)]
pub(crate) struct Opened(OnceLock<Arc<PromotionService>>);

impl Opened {
    pub(crate) fn set(&self, service: &Arc<PromotionService>) {
        // App dựng lại trên cùng `Opened` thì giữ service đầu; không test nào làm vậy.
        let _ = self.0.set(service.clone());
    }
}

fn service(app: &TestApp) -> Arc<PromotionService> {
    app.api::<Opened>().unwrap().0.get().unwrap().clone()
}

/// Module này cùng mọi thứ nó cần. Chưa có người dùng nào.
fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    // Đặt giờ TRƯỚC khi dựng: core chỉ chạy việc hằng ngày cho khách đã có từ trước giờ đó.
    test.clock().set(at(OPENING));
    with_module(depended(TestApp::builder(test)).setting("APP_CATALOG_LAW_PACK", "none"))
}

fn with_module(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    let opened = Arc::new(Opened::default());
    let module = crate::PromotionsModule { opened: opened.clone(), ..Default::default() };
    builder.provide::<Opened>(opened).module(module)
}

/// Thứ module cần, dạng giả, và mọi module nó đứng trên.
fn depended(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    depended_but_stock(builder).module(::inventory::module())
}

/// Như [`depended`], không có kho.
fn depended_but_stock(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    let (notifier, mailer) = (Arc::new(FakeNotifier::new()), Arc::new(FakeMailer::new()));
    builder
        .provide::<dyn AdministrativeUnits>(Arc::new(FakeAdministrativeUnits::sample()))
        .provide::<dyn Notifier>(notifier.clone())
        .provide::<FakeNotifier>(notifier)
        .provide::<dyn Mailer>(mailer)
        .module(content::module())
        .module(::catalog::module())
        .module(::customers::module())
        .module(::orders::module())
}

/// `boss`: mọi quyền; `lan`, `minh`: người mua, chỉ đăng nhập; `reader`: chỉ đọc chương trình; `nobody`: không quyền nào của module.
fn people(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    builder
        .user("boss", BOSS, &everything())
        .user("reader", 0x4ead, &["promotions.read"])
        .user("nobody", 0x0b0, &["catalog.read"])
        .user("lan", LAN, &[])
        .user("minh", MINH, &[])
}

fn at(raw: &str) -> Timestamp {
    Timestamp::parse_rfc3339(raw).unwrap()
}

/// 10 giờ sáng 20/8/2026 ở Việt Nam: không lễ, không đợt khuyến mại tập trung nào.
const OPENING: &str = "2026-08-20T03:00:00Z";
/// Hạn của các chương trình trong test: 31/8.
const CLOSING: &str = "2026-08-31T17:00:00Z";

/// Cửa hàng mở cửa: một kho, giao tiêu chuẩn 30.000 đ, nhận tại cửa hàng, đã khai thương nhân thực hiện khuyến mại.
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

/// Như trên, `root` là nút gốc của khách mà `boss` đang ở.
async fn stock_up_at(app: TestApp, root: Uuid) -> Store {
    app.clock().set(at(OPENING));
    let body = json!({"code": "K1", "name": "Kho 1", "org_id": root});
    let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(body)).await);
    let method = |name: &str, fee: i64, pickup: bool| {
        Some(json!({"org_id": root, "method": {"name": name, "fee_minor": fee, "pickup": pickup}}))
    };
    let uri = "/orders/shipping-methods";
    let delivery =
        id(&ok(&app, "boss", "POST", uri, method("Giao tiêu chuẩn", 30_000, false)).await);
    let pickup = id(&ok(&app, "boss", "POST", uri, method("Nhận tại cửa hàng", 0, true)).await);
    settle_in(&app, root, json!({})).await;
    Store { app, house, delivery, pickup }
}

/// Khai thương nhân ở nút `org`, và đổi thêm `change`.
async fn settle_in(app: &TestApp, org: Uuid, change: Value) {
    let mut own = json!({"seller_name": "Cửa hàng Ví Dụ", "seller_address": "1 Đường Ví Dụ", "seller_phone": "+842800000000", "area": "Toàn quốc"});
    merge(&mut own, change);
    ok(app, "boss", "PUT", &format!("/promotions/settings/{org}"), Some(own)).await;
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

async fn get(app: &TestApp, uri: &str) -> Value {
    ok(app, "boss", "GET", uri, None).await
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

fn minor(value: &Value, name: &str) -> i64 {
    value[name].as_i64().unwrap_or_else(|| panic!("{name}: {value}"))
}

fn root(app: &TestApp) -> OrgId {
    root_of(app.default_tenant().id())
}

/// Đè từng trường của `change` lên `body`, xuống cả các object bên trong; `null`: bỏ trường.
fn merge(body: &mut Value, change: Value) {
    for (name, value) in change.as_object().cloned().unwrap_or_default() {
        if value.is_null() {
            body.as_object_mut().unwrap().remove(&name);
        } else if value.is_object() && body[&name].is_object() {
            merge(&mut body[&name], value);
        } else {
            body[name] = value;
        }
    }
}

/// Hàng một biến thể giá `price` đang bán ở nút `org`; `more`: thêm vào thân lệnh. Trả (ID sản phẩm, ID biến thể).
async fn goods_at(
    app: &TestApp,
    sku: &str,
    price: i64,
    org: Option<OrgId>,
    more: Value,
) -> (String, String) {
    let mut body = json!({
        "kind": "physical",
        "org_id": org.map(|org| org.as_uuid()),
        "tax_category": "vat.standard_reducible",
        "translations": [{"locale": "vi", "name": format!("Hàng {sku}"), "unit": "cái"}],
        "variants": [{"sku": sku, "price": {"amount_minor": price}}],
    });
    merge(&mut body, more);
    let made = ok(app, "boss", "POST", "/catalog/products", Some(body)).await;
    ok(app, "boss", "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
    (id(&made), id(&made["variants"][0]))
}

/// Thân lệnh soạn một chương trình giảm 10% mọi hàng, mở từ lúc `OPENING` tới `CLOSING`, với các trường của `change`.
fn plan(change: Value) -> Value {
    let mut program = json!({
        "name": "Giảm 10%",
        "title": "Giảm 10% mọi hàng",
        "benefit": {"kind": "percent", "percent": "10"},
        "starts_at": OPENING,
        "ends_at": CLOSING,
    });
    merge(&mut program, change);
    program
}

/// Soạn và bật ở nút `org`.
async fn runs_at(app: &TestApp, org: Uuid, change: Value) -> String {
    let body = json!({"org_id": org, "program": plan(change)});
    let made = id(&ok(app, "boss", "POST", "/promotions/programs", Some(body)).await);
    ok(app, "boss", "POST", &format!("/promotions/programs/{made}/activate"), None).await;
    made
}

impl Store {
    /// Hàng chịu thuế 10% đang được giảm còn 8%, có sẵn 1000 cái trong kho. Trả ID biến thể.
    async fn goods(&self, sku: &str, price: i64) -> String {
        self.goods_with(sku, price, json!({})).await.1
    }

    async fn goods_with(&self, sku: &str, price: i64, more: Value) -> (String, String) {
        let (product, variant) = goods_at(self, sku, price, None, more).await;
        let body = json!({"warehouse_id": self.house, "kind": "receipt", "reason": "purchase",
            "lines": [{"variant_id": variant, "quantity": 1000}]});
        ok(self, "boss", "POST", "/inventory/movements", Some(body)).await;
        (product, variant)
    }

    /// Soạn một chương trình ở gốc, chưa bật; trả ID.
    async fn drafts(&self, change: Value) -> String {
        let body = json!({"org_id": root(self).as_uuid(), "program": plan(change)});
        id(&ok(self, "boss", "POST", "/promotions/programs", Some(body)).await)
    }

    /// Soạn và bật một chương trình ở gốc; trả ID.
    async fn runs(&self, change: Value) -> String {
        runs_at(self, root(self).as_uuid(), change).await
    }

    /// Chương trình chỉ mở bằng mã `code`, dùng chung không giới hạn trừ khi `terms` nói khác. Trả (chương trình, mã).
    async fn runs_with_code(&self, code: &str, change: Value, terms: Value) -> (String, String) {
        let mut own = json!({"trigger": "code"});
        merge(&mut own, change);
        let program = self.runs(own).await;
        let body = json!({"program_id": program, "code": code, "terms": terms});
        (program, id(&ok(self, "boss", "POST", "/promotions/codes", Some(body)).await))
    }

    async fn program(&self, id: &str) -> Value {
        get(self, &format!("/promotions/programs/{id}")).await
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

    async fn guest_cart(&self, lines: &[(&str, i64)]) -> String {
        let mut key: Option<String> = None;
        for (variant, count) in lines {
            let body = json!({"cart_key": key, "variant_id": variant, "quantity": count});
            let cart = ok(self, "", "POST", "/orders/cart/lines", Some(body)).await;
            key = key.or_else(|| cart["cart_key"].as_str().map(str::to_owned));
        }
        key.unwrap()
    }

    /// Xem trước giỏ `cart` (`None`: của `who`), giao tận nơi trừ khi `change` nói khác.
    async fn quote(&self, who: &str, cart: Option<&str>, change: Value) -> Value {
        let mut body = json!({"cart_key": cart, "shipping_method": self.delivery,
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}});
        merge(&mut body, change);
        ok(self, who, "POST", "/orders/checkout/quote", Some(body)).await
    }

    /// Xem trước rồi đặt đúng tổng đã thấy. Trả đơn như người mua thấy.
    async fn checks_out(&self, who: &str, cart: Option<&str>, change: Value) -> Value {
        let mut order = self.order(&format!("k-{}", Uuid::now_v7()), 0);
        order["cart_key"] = json!(cart);
        merge(&mut order, change);
        let quote = json!({"shipping_method": order["shipping_method"], "discount_codes": order["discount_codes"]});
        let quote = self.quote(who, cart, quote).await;
        order["expected_total_minor"] = quote["total_minor"].clone();
        ok(self, who, "POST", "/orders/checkout", Some(order)).await["order"].clone()
    }

    /// Khách vãng lai mua `lines`.
    async fn guest_buys(&self, lines: &[(&str, i64)], change: Value) -> Value {
        let cart = self.guest_cart(lines).await;
        self.checks_out("", Some(&cart), change).await
    }

    /// Người đang đăng nhập `who` mua `lines`.
    async fn buys(&self, who: &str, lines: &[(&str, i64)], change: Value) -> Value {
        self.fills(who, lines).await;
        self.checks_out(who, None, change).await
    }

    async fn fills(&self, who: &str, lines: &[(&str, i64)]) {
        for (variant, count) in lines {
            let body = json!({"variant_id": variant, "quantity": count});
            ok(self, who, "POST", "/orders/cart/lines", Some(body)).await;
        }
    }

    /// Đơn như nhân viên thấy.
    async fn seen(&self, order: &Value) -> Value {
        get(self, &format!("/orders/{}", id(order))).await
    }

    /// Một bước của đơn do `boss` làm, rồi mọi event tới nơi.
    async fn step(&self, order: &Value, what: &str) {
        let body = match what {
            "cancel" => Some(json!({"reason": "buyer_asked"})),
            "ship" | "deliver" => Some(json!({})),
            _ => None,
        };
        ok(self, "boss", "POST", &format!("/orders/{}/{what}", id(order)), body).await;
        drain(self).await;
    }

    /// Thử giỏ `lines` như nhân viên.
    async fn tries(&self, lines: &[(&str, i64)], change: Value) -> Value {
        let lines: Vec<Value> = lines
            .iter()
            .map(|(variant, count)| json!({"variant_id": variant, "quantity": count}))
            .collect();
        let mut body = json!({"org_id": root(self).as_uuid(), "lines": lines});
        merge(&mut body, change);
        ok(self, "boss", "POST", "/promotions/evaluate", Some(body)).await
    }
}

/// Mã gõ vào giỏ.
fn typed(codes: &[&str]) -> Value {
    json!({"discount_codes": codes})
}

/// (số lượt, số tiền) mà chương trình `id` đang đếm.
async fn counted(app: &TestApp, id: &str) -> (i64, i64) {
    let seen = get(app, &format!("/promotions/programs/{id}")).await;
    (minor(&seen, "used_count"), minor(&seen, "used_minor"))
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

/// Mọi bất biến của sổ ở khách `tenant`. Trả số lượt đang tính.
///
/// Số đếm của chương trình, của mã = các lượt chưa trả; không chương trình nào, mã nào vượt giới hạn; lượt và đơn của nó nói cùng một trạng thái; đơn ghi đúng tổng các lượt.
async fn audit_tenant(tenant: &TenantContext) -> usize {
    let read = tenant.db().read_latest();
    let uses = read.find::<Use>().order_asc(Use::ID).all().await.unwrap();
    let live = |one: &&Use| one.status != use_status::RELEASED;
    let programs = read.find::<Program>().all().await.unwrap();
    for program in &programs {
        let own: Vec<&Use> =
            uses.iter().filter(live).filter(|one| one.program_id == program.id).collect();
        let count = i64::try_from(own.len()).unwrap();
        let sum = own.iter().map(|one| one.amount_minor).sum::<i64>();
        assert_eq!(
            (program.used_count, program.used_minor),
            (count, sum),
            "{program:#?}\n{own:#?}"
        );
        assert!(program.max_uses.is_none_or(|most| count <= most), "{program:#?}");
        assert!(program.budget_minor.is_none_or(|most| sum <= most), "{program:#?}");
        let mut buyers: BTreeMap<(Option<Uuid>, Option<Uuid>), i64> = BTreeMap::new();
        for one in &own {
            *buyers.entry((one.customer_id, one.user_id)).or_default() += 1;
        }
        if let Some(most) = program.max_uses_per_buyer {
            let known =
                buyers.iter().filter(|((customer, user), _)| customer.is_some() || user.is_some());
            assert!(known.into_iter().all(|(_, count)| *count <= most), "{buyers:?}");
        }
    }
    for code in read.find::<Code>().all().await.unwrap() {
        let own = uses.iter().filter(live).filter(|one| one.code_id == Some(code.id)).count();
        assert_eq!(code.used_count, i64::try_from(own).unwrap(), "{code:?}");
        assert!(code.max_uses.is_none_or(|most| code.used_count <= most), "{code:?}");
    }
    for order in read.find::<UsedOrder>().all().await.unwrap() {
        let own: Vec<&Use> = uses.iter().filter(|one| one.order_id == order.id).collect();
        assert!(own.iter().all(|one| one.status == order.status), "{order:#?}\n{own:#?}");
        let here = own.iter().map(|one| one.amount_minor).sum::<i64>();
        assert!(here == order.discount_minor || order.taken_at.is_none(), "{order:#?}\n{own:#?}");
    }
    uses.iter().filter(live).count()
}

/// Như [`audit_tenant`] ở khách mặc định, và khớp với `orders`: đơn chưa huỷ có bao nhiêu tiền khuyến mại thì sổ ghi đúng bấy nhiêu, đơn đã huỷ hay lần đặt hỏng thì không còn lượt nào.
async fn audit(store: &Store) -> usize {
    let tenant = store.default_tenant();
    let count = audit_tenant(&tenant).await;
    let read = tenant.db().read_latest();
    let rows = read.find::<UsedOrder>().all().await.unwrap();
    let mut known: BTreeMap<Uuid, UsedOrder> = rows.into_iter().map(|row| (row.id, row)).collect();
    let (_, page) = call(store, "boss", "GET", "/orders?limit=200", None).await;
    for order in page["data"].as_array().unwrap() {
        let seen = store.seen(order).await;
        let offers = seen["discounts"].as_array().unwrap().iter();
        let offers = offers.filter(|one| one["source"] == "offer");
        let off: i64 = offers.map(|one| minor(one, "amount_minor")).sum();
        let row = known.remove(&uuid(&id(order)));
        if off == 0 {
            assert!(row.is_none(), "{seen}");
            continue;
        }
        let row = row.unwrap_or_else(|| panic!("đơn có khuyến mại mà sổ không ghi: {seen}"));
        assert_eq!(row.discount_minor, off, "{seen}");
        assert_eq!(row.total_minor, minor(&seen["amounts"], "total_minor"), "{seen}");
        assert_eq!(
            row.status == use_status::RELEASED,
            seen["status"] == "cancelled",
            "{row:?} {seen}"
        );
    }
    assert!(known.values().all(|row| row.status == use_status::RELEASED), "{known:#?}");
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

/// Module vừa chạy lại sau khi lỡ event: đúng loại job mà core xếp lúc đó.
async fn catch_up(app: &TestApp, tenant: &TenantContext) {
    let service = service(app);
    service.check_orders(tenant, true).await.unwrap();
    service.match_buyers(tenant, crate::people::MatchBuyers::default()).await.unwrap();
    drain(app).await;
}
