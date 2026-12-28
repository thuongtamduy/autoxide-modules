//! Đồ dùng chung của test.

use std::sync::Arc;

pub(crate) use autoxide_address::api::AdministrativeUnits;
use autoxide_address::api::testing::FakeAdministrativeUnits;
pub(crate) use autoxide_kernel::db::Queries as _;
pub(crate) use autoxide_kernel::mail::Mailer;
pub(crate) use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
pub(crate) use autoxide_kernel::time::{Duration, Timestamp};
pub(crate) use autoxide_notifications::api::Notifier;
pub(crate) use autoxide_notifications::api::testing::FakeNotifier;
pub(crate) use autoxide_testkit::http::{Method, StatusCode};
pub(crate) use autoxide_testkit::{FakeMailer, TestApp, TestAppBuilder, TestDatabase};
use orders::api::Orders;
pub(crate) use serde_json::{Value, json};
pub(crate) use uuid::Uuid;

use super::carrier::{Connector, FakeCarrier, sign};
use crate::entity::{Cash, History, Parcel, Update, booking, cash_state, kind};

/// Mọi quyền của module.
pub(crate) const ALL: [&str; 5] = [
    "shipping.read",
    "shipping.write",
    "shipping.labels.read",
    "shipping.cash.write",
    "shipping.manage",
];
/// Quyền ở module khác để dựng hàng, kho, đơn.
pub(crate) const SHOP: [&str; 19] = [
    "catalog.manage",
    "catalog.read",
    "catalog.write",
    "catalog.prices.write",
    "catalog.publish",
    "inventory.read",
    "inventory.write",
    "inventory.manage",
    "orders.read",
    "orders.write",
    "orders.fulfil",
    "orders.deliveries.backdate",
    "orders.cancel",
    "orders.discount",
    "orders.payments.write",
    "orders.payments.reverse",
    "orders.refund",
    "orders.manage",
    "kernel.settings.manage",
];
pub(crate) const BOSS: u128 = 0xb055;
pub(crate) const LAN: u128 = 0x1a;
pub(crate) const MINH: u128 = 0x2b;

pub(crate) fn everything() -> Vec<&'static str> {
    ALL.into_iter().chain(SHOP).collect()
}

/// Module này, hãng giả, và mọi thứ nó cần. Chưa có người dùng nào.
pub(crate) fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    builder_on(TestApp::builder(test))
}

/// Như [`builder`], trên một `builder` đã có vài module khác: bộ nối thêm phải đứng trước module này.
pub(crate) fn builder_on(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    let carrier = Arc::new(FakeCarrier::default());
    depended(builder)
        .provide::<FakeCarrier>(carrier.clone())
        .module(Connector(carrier))
        .module(crate::module())
}

/// Thứ module cần, dạng giả, và mọi module nó đứng trên.
pub(crate) fn depended(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    let (notifier, mailer) = (Arc::new(FakeNotifier::new()), Arc::new(FakeMailer::new()));
    builder
        .provide::<dyn AdministrativeUnits>(Arc::new(FakeAdministrativeUnits::sample()))
        .provide::<dyn Notifier>(notifier.clone())
        .provide::<FakeNotifier>(notifier)
        .provide::<dyn Mailer>(mailer.clone())
        .provide::<FakeMailer>(mailer)
        .setting("APP_CATALOG_LAW_PACK", "none")
        .setting("AUTOXIDE_HTTP_PUBLIC_URL", "http://localhost:8080")
        .module(content::module())
        .module(catalog::module())
        .module(customers::module())
        .module(inventory::module())
        .module(orders::module())
}

/// `boss`: mọi quyền; `clerk`: chỉ ghi kiện, không tiền, không nhãn, không ghi lùi ngày; `reader`: chỉ đọc; `nobody`: không quyền nào của module; `lan`, `minh`: người mua.
pub(crate) fn people(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    builder
        .user("boss", BOSS, &everything())
        .user("clerk", 0xc1e, &["shipping.read", "shipping.write"])
        .user("reader", 0xea, &["shipping.read"])
        .user("nobody", 0x0b0, &["catalog.read"])
        .user("lan", LAN, &[])
        .user("minh", MINH, &[])
}

pub(crate) fn at(raw: &str) -> Timestamp {
    Timestamp::parse_rfc3339(raw).unwrap()
}

/// Cửa hàng mở cửa ngày 20/12/2026 (thuế 8% còn hiệu lực): một kho, một nơi gửi; giao tiêu chuẩn 30.000 đ do shop tự giao, nhận tại cửa hàng, và giao qua hãng giả 25.000 đ.
pub(crate) struct Store {
    pub app: TestApp,
    pub house: String,
    pub own: String,
    pub pickup: String,
    pub fake: String,
}

pub(crate) async fn store(test: &TestDatabase) -> Store {
    stock_up(people(builder(test)).build().await.unwrap()).await
}

pub(crate) fn service_body(org: Uuid, name: &str, kind: &str) -> Value {
    let carrier = (kind == "carrier").then_some("fake");
    json!({"org_id": org, "service": {"name": name, "kind": kind, "carrier": carrier}})
}

/// Bảng phí một mức cho mọi nơi, có hiệu lực ngay.
pub(crate) fn flat(fee: i64) -> Value {
    json!({"rates": [{"fee_minor": fee, "min_days": 1, "max_days": 3}]})
}

/// Dựng kho, nơi gửi, cách giao trên một app đã có `boss`.
pub(crate) async fn stock_up(app: TestApp) -> Store {
    app.clock().set(at("2026-12-20T03:00:00Z"));
    let root = root(&app).as_uuid();
    let body = json!({"code": "K1", "name": "Kho 1", "org_id": root});
    let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(body)).await);
    let sender = json!({"sender": {"name": "Cửa hàng Ví Dụ", "phone": "0900 000 001", "province_code": "01", "commune_code": "00004", "line": "1 Kho"}});
    ok(&app, "boss", "PUT", &format!("/shipping/senders/{root}"), Some(sender)).await;
    let mut made = Vec::new();
    let all = [
        ("Giao tiêu chuẩn", "own", 30_000),
        ("Nhận tại cửa hàng", "pickup", 0),
        ("Giao qua hãng", "carrier", 25_000),
    ];
    for (name, kind, fee) in all {
        let body = service_body(root, name, kind);
        let service = id(&ok(&app, "boss", "POST", "/shipping/services", Some(body)).await);
        let uri = format!("/shipping/services/{service}/tariffs");
        ok(&app, "boss", "POST", &uri, Some(flat(fee))).await;
        made.push(service);
    }
    let own = json!({"bank_instructions": "NGAN HANG VI DU, 0000 0000, CUA HANG VI DU"});
    ok(&app, "boss", "PUT", &format!("/orders/settings/{root}"), Some(own)).await;
    let [own, pickup, fake] = made.try_into().unwrap();
    Store { app, house, own, pickup, fake }
}

impl std::ops::Deref for Store {
    type Target = TestApp;

    fn deref(&self) -> &TestApp {
        &self.app
    }
}

/// Gọi `/api/v1<uri>`; `who` rỗng: không đăng nhập; `If-Match: <version>` (`*`: phiên bản nào cũng được).
pub(crate) async fn call_at(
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

pub(crate) async fn call(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    call_at(app, who, method, uri, "*", body).await
}

/// Lệnh phải thành công; trả `data`.
pub(crate) async fn ok(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> Value {
    let (status, answer) = call(app, who, method, uri, body).await;
    assert!(status.is_success(), "{who} {method} {uri}: {status} {answer}");
    answer["data"].clone()
}

/// Lệnh phải hỏng với mã HTTP và mã lỗi này; trả cả thân lỗi.
pub(crate) async fn refused(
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
pub(crate) fn problems(answer: &Value) -> Vec<String> {
    let errors = answer["errors"].as_array().unwrap_or_else(|| panic!("{answer}")).iter();
    errors
        .map(|e| format!("{}:{}", e["field"].as_str().unwrap(), e["code"].as_str().unwrap()))
        .collect()
}

pub(crate) fn id(value: &Value) -> String {
    text(&value["id"])
}

pub(crate) fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a text: {value}")).to_owned()
}

pub(crate) fn uuid(value: &str) -> Uuid {
    Uuid::parse_str(value).unwrap()
}

pub(crate) fn minor(value: &Value, name: &str) -> i64 {
    value[name].as_i64().unwrap_or_else(|| panic!("{name}: {value}"))
}

pub(crate) fn root(app: &TestApp) -> OrgId {
    root_of(app.default_tenant().id())
}

/// Hàng vật lý một biến thể nặng `grams`, giá `price`, đang bán ở nút `org`; trả ID biến thể.
pub(crate) async fn goods_at(
    app: &TestApp,
    sku: &str,
    price: i64,
    grams: Option<i64>,
    org: Option<Uuid>,
) -> String {
    let body = json!({
        "kind": "physical",
        "org_id": org,
        "tax_category": "vat.standard_reducible",
        "translations": [{"locale": "vi", "name": format!("Hàng {sku}"), "unit": "cái"}],
        "variants": [{"sku": sku, "price": {"amount_minor": price}, "weight_grams": grams}],
    });
    let made = ok(app, "boss", "POST", "/catalog/products", Some(body)).await;
    ok(app, "boss", "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
    id(&made["variants"][0])
}

pub(crate) async fn receive(app: &TestApp, house: &str, variant: &str, count: i64) {
    let body = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase",
        "lines": [{"variant_id": variant, "quantity": count}]});
    ok(app, "boss", "POST", "/inventory/movements", Some(body)).await;
}

/// Mã cách giao `service` như người mua gửi lúc đặt.
pub(crate) fn chosen(service: &str) -> String {
    format!("shipping:{service}")
}

/// Đơn do nhân viên `who` nhập ở nút `org`, COD, phí giao 30.000 đ, đã xác nhận.
pub(crate) async fn order_at(
    app: &TestApp,
    who: &str,
    key: &str,
    org: Uuid,
    service: &str,
    lines: &[(&str, i64)],
) -> Value {
    let lines: Vec<Value> = lines
        .iter()
        .map(|(variant, count)| json!({"variant_id": variant, "quantity": count}))
        .collect();
    let body = json!({"key": key, "org_id": org, "name": "Ada Example", "email": "ada@example.com", "phone": "0912345678",
        "address": {"province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"}, "lines": lines, "shipping_method": chosen(service),
        "payment_method": "cod"});
    let made = ok(app, who, "POST", "/orders", Some(body)).await;
    ok(app, who, "POST", &format!("/orders/{}/confirm", id(&made)), None).await;
    ok(app, who, "GET", &format!("/orders/{}", id(&made)), None).await
}

impl Store {
    pub(crate) fn carrier(&self) -> Arc<FakeCarrier> {
        self.api::<FakeCarrier>().unwrap()
    }

    /// Hàng nặng 500 g, thuế 10% đang giảm còn 8%, có sẵn `count` cái trong kho.
    pub(crate) async fn goods(&self, sku: &str, price: i64, count: i64) -> String {
        let variant = goods_at(self, sku, price, Some(500), None).await;
        receive(self, &self.house, &variant, count).await;
        variant
    }

    /// (có sẵn, đang giữ) trong kho.
    pub(crate) async fn stock_of(&self, variant: &str) -> (i64, i64) {
        let uri = format!("/inventory/warehouses/{}/stock/{variant}", self.house);
        let row = ok(self, "boss", "GET", &uri, None).await;
        (minor(&row, "on_hand"), minor(&row, "reserved"))
    }

    /// Đơn COD đã xác nhận của `service`, một cái `variant`.
    pub(crate) async fn order(&self, service: &str, variant: &str) -> Value {
        let key = Uuid::now_v7().to_string();
        order_at(self, "boss", &key, root(self).as_uuid(), service, &[(variant, 1)]).await
    }

    /// Kiện của `order`, do `boss` lập.
    pub(crate) async fn pack(&self, order: &Value) -> Value {
        ok(self, "boss", "POST", "/shipping/parcels", Some(json!({"order_id": order["id"]}))).await
    }

    /// Đơn mới của `service` cùng kiện của nó.
    pub(crate) async fn packed(&self, service: &str, variant: &str) -> (Value, Value) {
        let order = self.order(service, variant).await;
        let parcel = self.pack(&order).await;
        (order, parcel)
    }

    /// Đơn trả trước đã trả đủ và đã gói, rồi khoản tiền bị đảo (ngân hàng đòi lại): từ đây đơn không cho hàng đi.
    pub(crate) async fn unpaid_again(&self, service: &str, variant: &str) -> (Value, Value) {
        let body = json!({"key": Uuid::now_v7().to_string(), "org_id": root(self).as_uuid(), "name": "Ada Example", "email": "ada@example.com", "phone": "0912345678",
            "lines": [{"variant_id": variant, "quantity": 1}], "address": {"province_code": "01", "commune_code": "00004", "line": "1"},
            "shipping_method": chosen(service), "payment_method": "bank_transfer"});
        let order = ok(self, "boss", "POST", "/orders", Some(body)).await;
        let uri = format!("/orders/{}", id(&order));
        ok(self, "boss", "POST", &format!("{uri}/confirm"), None).await;
        let early = json!({"order_id": order["id"]});
        refused(
            self,
            "boss",
            "POST",
            "/shipping/parcels",
            Some(early),
            (409, "shipping.order_not_paid"),
        )
        .await;
        let sum = minor(&self.order_seen(&order).await["amounts"], "total_minor");
        let pay = json!({"key": "truoc", "method": "bank_transfer", "amount_minor": sum, "reference": "GD-TRUOC"});
        ok(self, "boss", "POST", &format!("{uri}/payments"), Some(pay)).await;
        let parcel = self.pack(&order).await;
        let payment = text(&self.order_seen(&order).await["payments"][0]["id"]);
        let back = format!("{uri}/payments/{payment}/reverse");
        ok(self, "boss", "POST", &back, Some(json!({"note": "ngân hàng đòi lại"}))).await;
        drain(self).await;
        (self.order_seen(&order).await, parcel)
    }

    pub(crate) async fn seen(&self, parcel: &Value) -> Value {
        ok(self, "boss", "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
    }

    pub(crate) async fn order_seen(&self, order: &Value) -> Value {
        ok(self, "boss", "GET", &format!("/orders/{}", id(order)), None).await
    }

    /// `boss` ghi kiện đang ở `status`.
    pub(crate) async fn say(&self, parcel: &Value, body: Value) -> Value {
        let uri = format!("/shipping/parcels/{}/status", id(parcel));
        ok(self, "boss", "POST", &uri, Some(body)).await
    }

    pub(crate) async fn cannot_say(
        &self,
        parcel: &Value,
        body: Value,
        expected: (u16, &str),
    ) -> Value {
        let uri = format!("/shipping/parcels/{}/status", id(parcel));
        refused(self, "boss", "POST", &uri, Some(body), expected).await
    }

    /// Dòng tiền thu hộ của kiện.
    pub(crate) async fn cash_of(&self, parcel: &Value) -> Value {
        let uri = format!("/shipping/collections?parcel_id={}", id(parcel));
        let (_, page) = call(self, "boss", "GET", &uri, None).await;
        page["data"][0].clone()
    }

    /// Trạng thái trong hành trình, cũ trước; tin muộn có dấu `~`.
    pub(crate) async fn journey(&self, parcel: &Value) -> Vec<String> {
        let uri = format!("/shipping/parcels/{}/history?order=asc&limit=200", id(parcel));
        let (_, page) = call(self, "boss", "GET", &uri, None).await;
        let steps = page["data"].as_array().unwrap().iter();
        steps
            .map(|step| {
                let late = if step["moved"] == true { "" } else { "~" };
                format!("{late}{}", step["status"].as_str().unwrap())
            })
            .collect()
    }

    /// Địa chỉ nhận tin của khách mặc định ở hãng giả, từ sau `/api/v1`.
    pub(crate) async fn hook(&self) -> String {
        hook_of(self, "boss").await
    }

    /// Hãng gửi `updates` tới địa chỉ của khách mặc định, ký đúng.
    pub(crate) async fn tells(&self, updates: Value) {
        let hook = self.hook().await;
        let tenant = self.default_tenant().id();
        let (status, answer) = send(self, &hook, tenant, &updates).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
    }
}

pub(crate) async fn hook_of(app: &TestApp, who: &str) -> String {
    let (_, page) = call(app, who, "GET", "/shipping/carriers", None).await;
    let url = text(&page["data"][0]["webhook_url"]);
    url.strip_prefix("http://localhost:8080/api/v1").unwrap().to_owned()
}

/// Gửi tin tới `hook`, ký bằng khoá của khách `signer`.
pub(crate) async fn send(
    app: &TestApp,
    hook: &str,
    signer: TenantId,
    updates: &Value,
) -> (StatusCode, Value) {
    let body = json!({"updates": updates}).to_string().into_bytes();
    let signature = sign(signer, &body);
    send_raw(app, hook, &signature, body).await
}

pub(crate) async fn send_raw(
    app: &TestApp,
    hook: &str,
    signature: &str,
    body: Vec<u8>,
) -> (StatusCode, Value) {
    let request = app
        .post(&format!("/api/v1{hook}"))
        .header("content-type", "application/json")
        .header("x-signature", signature)
        .without_idempotency_key();
    let answer = request.bytes(body).send().await.unwrap();
    // Tin ghi xong rồi mới làm theo, bằng job: làm thay job đó ở đây, vì chạy job của app thì mọi việc theo lịch cũng chạy.
    if answer.status_code().is_success() {
        let service = app.api::<crate::service::ShippingService>().unwrap();
        let heard = std::mem::take(&mut *service.heard.lock().unwrap());
        let work = async {
            for (tenant, ids) in heard {
                for id in ids {
                    let _ = Box::pin(service.work_or_forward(&tenant, id)).await;
                }
            }
        };
        // `Box::pin`: bản debug giữ cả chuỗi `async` này trên stack của test.
        app.clock().run(Box::pin(work)).await;
    }
    (answer.status_code(), if answer.body().is_empty() { Value::Null } else { answer.json() })
}

/// Giao mọi event và chạy mọi job tới khi hết việc.
pub(crate) async fn drain(app: &TestApp) {
    for _ in 0..600 {
        if app.run_jobs().await.unwrap() + app.deliver_events().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

/// `time` trôi qua, và mọi việc theo lịch trong khoảng đó đã chạy. Lượt đầu ngày rải trong nửa giờ, nên đi thêm một giờ.
pub(crate) async fn pass(app: &TestApp, time: Duration) {
    app.clock().advance(time);
    drain(app).await;
    app.clock().advance(Duration::from_hours(1));
    drain(app).await;
}

/// Đồng hồ của test đứng trước ngày thật: khách dựng sẵn "sinh ra" sau mọi lượt theo lịch nên job theo lịch không bao giờ tới nó. Lùi ngày sinh lại.
pub(crate) async fn born_earlier(app: &TestApp) {
    use self::raw::SqlQueries as _;
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let sql = write
        .sql("UPDATE kernel_tenants SET created_at = :at")
        .bind("at", at("2026-12-01T00:00:00Z"));
    sql.execute().await.unwrap();
    write.commit().await.unwrap();
}

/// Mọi bất biến của mọi kiện của khách, đối chiếu với đơn và tiền. Gọi khi không còn việc nào dở. Trả số kiện.
///
/// - Một đơn không có hai kiện còn sống.
/// - Kiện đã giao ⇔ đơn đã giao, đúng cùng lúc; kiện đã đi thì đơn đã đi; kiện đóng vì hàng về thì đơn đã huỷ. Kiện mang `problem` thì được lệch, vì đó là điều `problem` nói.
/// - Trạng thái của kiện là bước cuối có `moved` trong hành trình.
/// - Khoản thu hộ `recorded` có tiền thì là MỘT khoản đã trả của đơn, đúng số; khoản khác thì không.
pub(crate) async fn audit_tenant(app: &TestApp, tenant: &TenantContext) -> usize {
    let read = tenant.db().read_latest();
    let parcels = read.find::<Parcel>().order_asc(Parcel::ID).all().await.unwrap();
    let orders = app.api::<dyn Orders>().unwrap();
    for parcel in &parcels {
        let order = orders.orders(tenant, &[parcel.order_id]).await.unwrap().pop();
        let order = order.unwrap_or_else(|| panic!("no order: {}", parcel.number));
        let place = format!("{} {} {order:?}", parcel.number, parcel.status);
        assert_eq!(parcel.org_id, order.org_id, "{place}");
        assert!(parcel.doing.is_none(), "{place}");
        let live = parcels.iter().filter(|one| one.order_id == parcel.order_id);
        assert!(live.filter(|one| one.status != "cancelled").count() <= 1, "{place}");
        if parcel.problem.is_none() {
            match parcel.status.as_str() {
                "delivered" => assert_eq!(parcel.delivered_at, order.delivered_at, "{place}"),
                "picked_up" | "in_transit" | "failed" | "returning" => {
                    assert_eq!(order.status, "shipped", "{place}");
                }
                "returned" | "lost" if parcel.settled => {
                    assert_eq!(order.status, "cancelled", "{place}");
                }
                "returned" | "lost" => assert_eq!(order.status, "shipped", "{place}"),
                // Đơn có thể đã giao bằng một kiện gói lại sau đó.
                "cancelled" => {}
                _ => assert!(order.delivered_at.is_none(), "{place}"),
            }
        }
        assert_eq!(parcel.booked_in.is_some(), parcel.carrier.is_some(), "{place}");
        if parcel.booking == booking::BOOKED {
            assert!(parcel.tracking_code.is_some() && parcel.kind == kind::CARRIER, "{place}");
        }
        let find = read.find::<History>().filter(History::PARCEL_ID.eq(parcel.id));
        let steps = find.order_asc(History::ID).all().await.unwrap();
        let last = steps.iter().rfind(|step| step.moved).unwrap();
        assert_eq!(last.status, parcel.status, "{place}");
        let find = read.find::<Cash>().filter(Cash::PARCEL_ID.eq(parcel.id));
        let cash = find.all().await.unwrap();
        assert!(cash.len() <= 1, "{place}");
        let paid = cod_of(app, tenant, parcel.order_id).await;
        for row in cash {
            assert_eq!((row.org_id, row.order_id), (parcel.org_id, parcel.order_id), "{place}");
            assert_ne!(row.state, cash_state::TO_RECORD, "{place}");
            let posted = row.payment_id.is_some();
            let real = row.collected_minor.unwrap_or(0) > 0;
            assert_eq!(posted, row.state == cash_state::RECORDED && real, "{place}");
            if let Some(payment) = row.payment_id {
                let same = paid.iter().filter(|(id, _)| *id == payment);
                let sums: Vec<i64> = same.map(|(_, amount)| *amount).collect();
                assert_eq!(sums, [row.collected_minor.unwrap()], "{place}");
            }
        }
    }
    let known: Vec<Uuid> = parcels.iter().map(|parcel| parcel.id).collect();
    for row in read.find::<Update>().all().await.unwrap() {
        assert!(row.parcel_id.is_none_or(|parcel| known.contains(&parcel)), "{}", row.tracking_key);
    }
    parcels.len()
}

/// Các khoản tiền mặt đã nhận của đơn, đọc bằng SQL của test qua bảng của `orders`: (id, số tiền).
async fn cod_of(app: &TestApp, tenant: &TenantContext, order: Uuid) -> Vec<(Uuid, i64)> {
    let boss = autoxide_kernel::access::Principal::new(
        Uuid::from_u128(BOSS),
        everything().into_iter().map(str::to_owned),
    );
    let auditor = format!("auditor-{}", tenant.id().as_uuid());
    app.users().set(&auditor, boss.in_tenant(tenant.id()));
    let seen = ok(app, &auditor, "GET", &format!("/orders/{order}"), None).await;
    let rows = seen["payments"].as_array().unwrap().iter();
    rows.filter(|row| row["kind"] == "payment")
        .map(|row| (uuid(&id(row)), minor(row, "amount_minor")))
        .collect()
}

pub(crate) async fn audit(app: &TestApp) -> usize {
    drain(app).await;
    audit_tenant(app, &app.default_tenant()).await
}

/// Kiện trống cho test hàm thuần.
pub(crate) fn blank_parcel() -> Parcel {
    let at = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
    Parcel {
        id: Uuid::nil(),
        tenant_id: TenantId::from_uuid(Uuid::nil()).into(),
        org_id: Uuid::nil(),
        order_id: Uuid::nil(),
        position: 1,
        number: "DH-1".to_owned(),
        order_number: "DH".to_owned(),
        kind: kind::OWN.to_owned(),
        service_id: None,
        service_name: "Giao".to_owned(),
        carrier: None,
        carrier_service: None,
        carrier_name: None,
        tracking_code: None,
        tracking_key: None,
        booking: booking::NONE.to_owned(),
        booked_in: None,
        booked_ref: None,
        code_given: false,
        code_lost: false,
        booking_at: at,
        status: "waiting".to_owned(),
        status_at: at,
        reason: None,
        attempts: 0,
        settled: false,
        doing: None,
        doing_by: None,
        doing_by_kind: None,
        doing_at: None,
        problem: None,
        problem_at: None,
        weight_grams: 0,
        length_mm: None,
        width_mm: None,
        height_mm: None,
        province_code: None,
        commune_code: None,
        currency: "VND".to_owned(),
        goods_minor: 0,
        cash_minor: 0,
        asked_minor: None,
        asks: 0,
        asked_at: None,
        address_at: None,
        asked_address_at: None,
        expected_from: None,
        expected_to: None,
        late_told: None,
        note: None,
        cancel_note: None,
        picked_up_at: None,
        delivered_at: None,
        delivery_minutes: None,
        closed_at: None,
        cleaned_at: None,
        label_asked_at: None,
        code_at: None,
        code_homes: None,
        created_by: None,
        created_by_kind: "system".to_owned(),
        created_at: at,
        updated_at: at,
    }
}

/// Cây tổ chức: gốc → A → A1; gốc → B.
pub(crate) struct Tree {
    pub root: OrgId,
    pub a: OrgId,
    pub b: OrgId,
    pub a1: OrgId,
}

impl Tree {
    pub(crate) async fn plant(tenant: &TenantContext) -> Tree {
        let unit = || OrgId::from_uuid(Uuid::now_v7());
        let (a, b, a1) = (unit(), unit(), unit());
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), a, root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), b, root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), a1, a, 8).await.unwrap();
        write.commit().await.unwrap();
        Tree { root, a, b, a1 }
    }
}

#[cfg(test)]
mod raw {
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
}
