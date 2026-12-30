//! Cửa hàng nhiều nút dùng chung cho nhiều file test: cây tổ chức, kho và hàng ở một nút, cổng thanh toán giả có thể trả lời "đang chờ".

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};

use super::*;
use crate::api::{PaymentRequest, PaymentStart, Payments, RefundOutcome, RefundRequest};

/// Cổng: ghi mọi lệnh; `waits` thì khoản hoàn nào cũng "đang chờ".
#[derive(Default)]
pub(super) struct Gateway {
    pub(super) started: Mutex<Vec<(Uuid, i64)>>,
    pub(super) asked: Mutex<Vec<Uuid>>,
    pub(super) waits: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl Payments for Gateway {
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
        self.asked.lock().unwrap().push(request.refund_id);
        if self.waits.load(Ordering::SeqCst) {
            return Ok(RefundOutcome::Waiting);
        }
        Ok(RefundOutcome::Refunded { reference: format!("R{}", request.refund_id.simple()) })
    }
}

struct GatewayModule(Arc<Gateway>);

impl Module for GatewayModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("fakepay", "A gateway, for tests.").depends_on(["orders"])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn Payments>(self.0.clone())
    }
}

pub(super) fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

pub(super) fn buyer(user: u128) -> Principal {
    Principal::new(Uuid::from_u128(user), Vec::<String>::new())
}

/// Sửa thẳng một đơn, như thể máy chủ chết đúng lúc đó.
macro_rules! force {
    ($tenant:expr, $order:expr, $($column:ident = $value:expr),+ $(,)?) => {{
        let write = $tenant.db().begin_write().await.unwrap();
        let update = write.update::<Order>().filter(Order::ID.eq(uuid(&id($order))));
        let update = update$(.set(Order::$column, $value))+;
        assert_eq!(update.exec().await.unwrap(), 1);
        write.commit().await.unwrap();
    }};
}
pub(super) use force;

pub(super) async fn row(tenant: &TenantContext, order: &Value) -> Option<Order> {
    let read = tenant.db().read_latest();
    read.find::<Order>().filter(Order::ID.eq(uuid(&id(order)))).one().await.unwrap()
}

pub(super) struct World {
    pub(super) app: TestApp,
    pub(super) gateway: Arc<Gateway>,
    pub(super) acme: TenantContext,
    pub(super) tree: Tree,
    /// Kho, và nút của nó.
    pub(super) house: String,
    pub(super) pan: String,
}

impl std::ops::Deref for World {
    type Target = TestApp;

    fn deref(&self) -> &TestApp {
        &self.app
    }
}

/// `central`: kho ở GỐC, phục vụ mọi nút dưới; không thì kho ở nhánh A.
pub(super) async fn world(test: &TestDatabase, central: bool) -> World {
    let gateway = Arc::new(Gateway::default());
    let app = builder(test)
        .module(GatewayModule(gateway.clone()))
        .tenant("acme")
        .principal_in("acme", "boss", boss())
        .principal_in("acme", "lan", buyer(LAN))
        .publish_users()
        .build()
        .await
        .unwrap();
    // Sau giờ thật lúc chạy test: khách thuê do builder tạo mang giờ thật, và core chỉ xếp job định kỳ cho khách có từ trước lượt đó.
    app.clock().set(Timestamp::now() + Duration::from_days(1));
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::planned().plant(&acme).await;
    let (house, pan) = shop(
        &app,
        "boss",
        if central { tree.root } else { tree.a },
        if central { tree.root } else { tree.a },
        "",
    )
    .await;
    World { app, gateway, acme, tree, house, pan }
}

/// Kho ở nút `at` có 50 chảo của nút `org`. Trả (kho, chảo).
pub(super) async fn shop(
    app: &TestApp,
    who: &str,
    at: OrgId,
    org: OrgId,
    tail: &str,
) -> (String, String) {
    let house = json!({"code": format!("K{tail}"), "name": "Kho", "org_id": at.as_uuid()});
    let house = id(&ok(app, who, "POST", "/inventory/warehouses", Some(house)).await);
    let body = json!({"kind": "physical", "org_id": org.as_uuid(), "translations": [{"locale": "vi", "name": format!("Chảo{tail}")}],
        "variants": [{"sku": format!("CHAO{tail}"), "price": {"amount_minor": 100_000}}]});
    let made = ok(app, who, "POST", "/catalog/products", Some(body)).await;
    ok(app, who, "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
    let pan = id(&made["variants"][0]);
    let body = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": pan, "quantity": 50}]});
    ok(app, who, "POST", "/inventory/movements", Some(body)).await;
    (house, pan)
}

pub(super) fn entered(key: &str, org: Uuid, goods: &str, change: Value) -> Value {
    let mut body = json!({"key": key, "org_id": org, "name": "Ada Example", "phone": "0912345678", "email": "ada@example.com", "shipping_fee_minor": 0,
        "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": goods, "quantity": 1}], "payment_method": "cod"});
    merge(&mut body, change);
    body
}

pub(super) async fn stock_in(
    app: &TestApp,
    who: &str,
    house: &str,
    variant: &str,
) -> (i64, i64, i64) {
    let row =
        ok(app, who, "GET", &format!("/inventory/warehouses/{house}/stock/{variant}"), None).await;
    (minor(&row, "on_hand"), minor(&row, "reserved"), minor(&row, "available"))
}

/// Dịch vụ của gốc, bán ở mọi nút.
pub(super) async fn goods_shared(world: &World) -> String {
    goods_at(&world.app, "DV", 100_000, None, None, "service").await
}

pub(super) async fn warehouse(app: &TestApp, who: &str, code: &str, at: OrgId) -> String {
    let body = json!({"code": code, "name": code, "org_id": at.as_uuid()});
    id(&ok(app, who, "POST", "/inventory/warehouses", Some(body)).await)
}

pub(super) async fn moves(
    app: &TestApp,
    who: &str,
    house: &str,
    kind: &str,
    variant: &str,
    count: i64,
) {
    let reason = if kind == "receipt" { "purchase" } else { "damage" };
    let body = json!({"warehouse_id": house, "kind": kind, "reason": reason, "lines": [{"variant_id": variant, "quantity": count}]});
    ok(app, who, "POST", "/inventory/movements", Some(body)).await;
}

pub(super) async fn all_holds(app: &TestApp, tenant: &TenantContext, order: &Value) -> Vec<String> {
    let inventory = app.api::<dyn Inventory>().unwrap();
    let mut found = Vec::new();
    for attempt in 1..=4 {
        let key = format!("{}:{attempt}", id(order));
        if let Some(hold) = inventory.find_hold(tenant, HoldKey::new("orders", &key)).await.unwrap()
        {
            let count: i64 = hold.lines.iter().map(|line| line.quantity).sum();
            found.push(format!("{attempt}:{:?}:{count}", hold.status));
        }
    }
    found
}

/// Hàng chung của gốc (đang bán ở mọi nút): `at_branch` cái ở kho nhánh, `at_root` cái ở kho tổng. Trả (biến thể, kho tổng).
pub(super) async fn shared_goods(world: &World, at_branch: i64, at_root: i64) -> (String, String) {
    let pan = goods_at(&world.app, "CHUNG", 100_000, None, None, "physical").await;
    let central = warehouse(world, "boss", "TONG", world.tree.root).await;
    if at_branch > 0 {
        moves(world, "boss", &world.house, "receipt", &pan, at_branch).await;
    }
    if at_root > 0 {
        moves(world, "boss", &central, "receipt", &pan, at_root).await;
    }
    (pan, central)
}
