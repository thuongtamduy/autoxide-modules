//! tách, gộp khách thuê khi đơn đang dở.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};

use super::*;
use crate::api::{
    Orders, PaymentOutcome, PaymentRequest, PaymentResult, PaymentStart, Payments, RefundOutcome,
    RefundRequest,
};
use crate::entity::{Cart, CartLine, Counter, History, ReturnLine, Settings, delivery_status};

/// Cổng: ghi mọi lệnh kèm khách thuê; `waits` thì khoản hoàn nào cũng "đang chờ".
#[derive(Default)]
pub(super) struct Gateway {
    pub(super) started: Mutex<Vec<(Uuid, i64)>>,
    pub(super) asked: Mutex<Vec<(Uuid, Uuid)>>,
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
        tenant: &TenantContext,
        request: RefundRequest<'_>,
    ) -> Result<RefundOutcome, Error> {
        self.asked.lock().unwrap().push((tenant.id().as_uuid(), request.refund_id));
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
        context.require::<dyn Orders>()?.plug_payments(self.0.clone())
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

/// Số dòng ở từng bảng của khách, trừ bảng phụ của kernel.
async fn left(tenant: &TenantContext) -> Vec<(&'static str, i64)> {
    let read = tenant.db().read_latest();
    vec![
        ("order", read.find::<Order>().count().await.unwrap()),
        ("line", read.find::<Line>().count().await.unwrap()),
        ("part", read.find::<Part>().count().await.unwrap()),
        ("discount", read.find::<OrderDiscount>().count().await.unwrap()),
        ("payment", read.find::<Payment>().count().await.unwrap()),
        ("return", read.find::<Return>().count().await.unwrap()),
        ("return_line", read.find::<ReturnLine>().count().await.unwrap()),
        ("history", read.find::<History>().count().await.unwrap()),
        ("settings", read.find::<Settings>().count().await.unwrap()),
        ("cart", read.find::<Cart>().count().await.unwrap()),
        ("cart_line", read.find::<CartLine>().count().await.unwrap()),
        ("counter", read.find::<Counter>().count().await.unwrap()),
    ]
}

pub(super) struct World {
    pub(super) app: TestApp,
    pub(super) gateway: Arc<Gateway>,
    pub(super) acme: TenantContext,
    pub(super) tree: Tree,
    /// Kho, và nút của nó.
    pub(super) house: String,
    pub(super) pan: String,
    pub(super) service: String,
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
        .tenant_dedicated("beta")
        .placement("spare")
        .principal_in("acme", "boss", boss())
        .principal_in("acme", "lan", buyer(LAN))
        .principal_in("beta", "beta", boss())
        .principal_in("beta", "beta-lan", buyer(LAN))
        .publish_users()
        .build()
        .await
        .unwrap();
    // Sau giờ thật lúc chạy test: khách thuê do builder tạo mang giờ thật, và core chỉ xếp job định kỳ cho khách có từ trước lượt đó.
    app.clock().set(Timestamp::now() + Duration::from_days(1));
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::planned().plant(&acme).await;
    let (house, pan, service) = shop(
        &app,
        "boss",
        if central { tree.root } else { tree.a },
        if central { tree.root } else { tree.a },
        "",
    )
    .await;
    World { app, gateway, acme, tree, house, pan, service }
}

/// Kho ở nút `at` có 50 chảo; chảo và dịch vụ của nút `org`.
pub(super) async fn shop(
    app: &TestApp,
    who: &str,
    at: OrgId,
    org: OrgId,
    tail: &str,
) -> (String, String, String) {
    let house = json!({"code": format!("K{tail}"), "name": "Kho", "org_id": at.as_uuid()});
    let house = id(&ok(app, who, "POST", "/inventory/warehouses", Some(house)).await);
    let mut made = Vec::new();
    for kind in ["physical", "service"] {
        let body = json!({"kind": kind, "org_id": org.as_uuid(), "translations": [{"locale": "vi", "name": format!("{kind}{tail}")}],
            "variants": [{"sku": format!("{kind}{tail}"), "price": {"amount_minor": 100_000}}]});
        let one = ok(app, who, "POST", "/catalog/products", Some(body)).await;
        ok(app, who, "POST", &format!("/catalog/products/{}/put-on-sale", id(&one)), None).await;
        made.push(id(&one["variants"][0]));
    }
    let body = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": made[0], "quantity": 50}]});
    ok(app, who, "POST", "/inventory/movements", Some(body)).await;
    (house, made[0].clone(), made[1].clone())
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

/// Kho tổng ở gốc: nhánh tách đi với các đơn đã nhận. Phần hàng kho tổng giữ cho chúng phải về lại, tự động hay bằng tay.
#[tokio::test]
async fn kho_tong_khong_giu_mai() {
    TestDatabase::run(async |test| {
        let world = world(test, true).await;
        let a = world.tree.a.as_uuid();
        // Đối chứng: đơn cùng loại bị huỷ thì hàng về ngay.
        let control =
            ok(&world, "boss", "POST", "/orders", Some(entered("0", a, &world.pan, json!({}))))
                .await;
        ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(&control)), None).await;
        assert_eq!(stock_in(&world, "boss", &world.house, &world.pan).await, (50, 1, 49));
        ok(
            &world,
            "boss",
            "POST",
            &format!("/orders/{}/cancel", id(&control)),
            Some(json!({"reason": "other"})),
        )
        .await;
        assert_eq!(stock_in(&world, "boss", &world.house, &world.pan).await, (50, 0, 50));

        let confirmed =
            ok(&world, "boss", "POST", "/orders", Some(entered("1", a, &world.pan, json!({}))))
                .await;
        ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(&confirmed)), None).await;
        let pending =
            ok(&world, "boss", "POST", "/orders", Some(entered("2", a, &world.pan, json!({}))))
                .await;
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        drain(&world).await;
        for order in [&confirmed, &pending] {
            let uri = format!("/orders/{}/cancel", id(order));
            ok(&world, "north", "POST", &uri, Some(json!({"reason": "other"}))).await;
        }
        // Đơn hai tuần sau vẫn giữ được hàng của nó nếu nó còn ở đây; đơn đã đi thì sau hạn giữ hàng tự về.
        pass(&world, Duration::from_days(31)).await;
        assert_eq!(
            stock_in(&world, "boss", &world.house, &world.pan).await,
            (50, 0, 50),
            "kho tổng vẫn giữ hàng cho đơn không còn ở đây"
        );
    })
    .await
    .unwrap();
}

/// Mọi việc dở, kho đi cùng nhánh: khách mới làm nốt, khách cũ không còn gì.
#[tokio::test]
async fn tach_khi_moi_viec_con_do() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let (a, b) = (world.tree.a.as_uuid(), world.tree.b.as_uuid());
        let make = async |key: &str, steps: &[&str]| {
            let order = ok(&world, "boss", "POST", "/orders", Some(entered(key, a, &world.pan, json!({})))).await;
            for step in steps {
                ok(&world, "boss", "POST", &format!("/orders/{}/{step}", id(&order)), Some(json!({}))).await;
            }
            order
        };
        let shared = goods_shared(&world).await;
        let to_hold = make("to_hold", &[]).await;
        let to_keep = make("to_keep", &["confirm"]).await;
        let to_release = make("to_release", &[]).await;
        let to_commit = make("to_commit", &["confirm"]).await;
        let to_take = make("to_take", &["confirm", "ship"]).await;
        let placing = make("placing", &[]).await;
        let back = make("back", &["confirm", "ship", "deliver"]).await;
        let pending = make("pending", &[]).await;
        let stays = ok(&world, "boss", "POST", "/orders", Some(entered("b", b, &shared, json!({"address": null, "shipping_fee_minor": null})))).await;
        // Giao muộn, ghi lùi ngày.
        let late = make("late", &["confirm", "ship"]).await;
        let shipped = row(&world.acme, &late).await.unwrap().shipped_at.unwrap();
        world.clock().advance(Duration::from_hours(20));
        ok(&world, "boss", "POST", &format!("/orders/{}/deliver", id(&late)), Some(json!({"delivered_at": shipped}))).await;
        // Yêu cầu trả hàng còn mở, và một cái đã nhận mà kho chưa nhập.
        let uri = format!("/orders/{}", id(&back));
        let part = ok(&world, "boss", "GET", &uri, None).await["lines"][0]["parts"][0]["id"].clone();
        let ask = json!({"order_id": back["id"], "key": "1", "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
        let open = ok(&world, "boss", "POST", "/orders/returns", Some(ask)).await;
        // Khoản hoàn đang chờ cổng.
        world.gateway.waits.store(true, Ordering::SeqCst);
        ok(&world, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
        let refund = {
            let order = ok(&world, "boss", "POST", "/orders", Some(entered("online", a, &world.pan, json!({"payment_method": "fakepay"})))).await;
            force!(world.acme, &order, USER_ID = Some(Uuid::from_u128(LAN)));
            ok(&world, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({}))).await;
            let (payment, amount) = *world.gateway.started.lock().unwrap().last().unwrap();
            let outcome = PaymentOutcome::Paid { amount_minor: amount, currency: Currency::VND };
            let orders = world.api::<dyn Orders>().unwrap();
            orders.payment_result(&world.acme, "fakepay", PaymentResult::new(payment, "TX1", outcome)).await.unwrap();
            ok(&world, "boss", "POST", &format!("/orders/{}/cancel", id(&order)), Some(json!({"reason": "other"}))).await;
            let body = json!({"key": "1", "amount_minor": amount, "payment_id": payment});
            let refund = ok(&world, "boss", "POST", &format!("/orders/{}/refunds", id(&order)), Some(body)).await;
            assert_eq!(refund["status"], "pending");
            (order, refund)
        };
        ok(&world, "lan", "POST", "/orders/cart/lines", Some(json!({"variant_id": world.pan, "quantity": 1}))).await;
        drain(&world).await;
        audit_tenant(&world, &world.acme).await;
        let now = Timestamp::now();
        force!(world.acme, &to_hold, STOCK = stock::TO_HOLD.to_owned(), STOCK_AT = now);
        force!(world.acme, &to_keep, STOCK = stock::TO_KEEP.to_owned(), STOCK_AT = now);
        force!(world.acme, &to_release, STATUS = status::CANCELLED.to_owned(), EXPIRES_AT = None, STOCK = stock::TO_RELEASE.to_owned(), STOCK_AT = now);
        force!(world.acme, &to_commit, STOCK = stock::TO_COMMIT.to_owned(), STOCK_AT = now);
        force!(world.acme, &to_take, STATUS = status::CANCELLED.to_owned(), DELIVERY_STATUS = delivery_status::UNDELIVERED.to_owned(), STOCK = stock::TO_TAKE_BACK.to_owned(), STOCK_AT = now);
        force!(world.acme, &placing, STATUS = status::PLACING.to_owned(), STOCK = stock::TO_HOLD.to_owned(), NUMBER = None, PLACED_AT = None, STOCK_AT = now, CREATED_AT = now);

        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        // Tin của cổng tới khách cũ: không có. Tới khách mới: ghi.
        let orders = world.api::<dyn Orders>().unwrap();
        let told = orders.refund_result(&world.acme, "fakepay", uuid(&id(&refund.1)), RefundOutcome::Refunded { reference: "R".into() }).await;
        assert!(told.is_err());
        world.gateway.waits.store(false, Ordering::SeqCst);
        world.gateway.asked.lock().unwrap().clear();
        for _ in 0..3 {
            pass(&world, Duration::from_mins(20)).await;
        }
        let expected = [
            (&to_hold, "pending", "held"),
            (&to_keep, "confirmed", "held"),
            (&to_release, "cancelled", "released"),
            (&to_commit, "shipped", "committed"),
            (&to_take, "cancelled", "taken_back"),
            (&back, "delivered", "committed"),
            (&pending, "pending", "held"),
            (&late, "delivered", "committed"),
            (&refund.0, "cancelled", "released"),
        ];
        for (order, status, stock) in expected {
            assert!(row(&world.acme, order).await.is_none(), "{order} còn ở khách cũ");
            let now = row(&north, order).await.unwrap();
            assert_eq!((now.status.as_str(), now.stock.as_str()), (status, stock), "{order}");
        }
        // Lần đặt dở không ai gọi lại: bỏ.
        assert!(row(&north, &placing).await.is_none() && row(&world.acme, &placing).await.is_none());
        assert_eq!(row(&north, &refund.0).await.unwrap().refunded_minor, 100_000);
        assert_eq!(world.gateway.asked.lock().unwrap().len(), 1);
        let late_now = row(&north, &late).await.unwrap();
        assert_eq!(late_now.delivered_at, Some(shipped));
        ok(&world, "north", "POST", &format!("/orders/returns/{}/receive", id(&open)), Some(json!({}))).await;
        // Hàng của đơn trả quay về một lần.
        audit_tenant(&world, &north).await;
        audit_tenant(&world, &world.acme).await;
        assert!(row(&world.acme, &stays).await.is_some());
        // Đơn chờ thì tự hết hạn ở khách mới.
        pass(&world, Duration::from_days(4)).await;
        assert_eq!(row(&north, &pending).await.unwrap().status, "cancelled");
        assert_eq!(row(&north, &to_hold).await.unwrap().status, "cancelled");
        let (on_hand, reserved, _) = stock_in(&world, "north", &world.house, &world.pan).await;
        // Ra kho: to_commit, late. Đã về: to_take, back. Còn giữ: to_keep.
        assert_eq!((on_hand, reserved), (48, 1));
        audit_tenant(&world, &north).await;
        let gone = left(&world.acme).await;
        assert_eq!(gone.iter().find(|(name, _)| *name == "order").unwrap().1, 1);
        assert_eq!(gone.iter().find(|(name, _)| *name == "payment").unwrap().1, 0);
        assert_eq!(gone.iter().find(|(name, _)| *name == "return_line").unwrap().1, 0);
    })
    .await
    .unwrap();
}

/// Lần đặt dở của nhân viên sang khách mới rồi thành đơn ở đó: số của nó không được chặn lần gộp về.
#[tokio::test]
async fn dat_do_roi_gop_ve() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let (a, b) = (world.tree.a.as_uuid(), world.tree.b.as_uuid());
        let shared = goods_shared(&world).await;
        let body = entered("do", a, &world.pan, json!({}));
        let placing = ok(&world, "boss", "POST", "/orders", Some(body.clone())).await;
        let now = Timestamp::now();
        force!(
            world.acme,
            &placing,
            STATUS = status::PLACING.to_owned(),
            STOCK = stock::TO_HOLD.to_owned(),
            NUMBER = None,
            PLACED_AT = None,
            STOCK_AT = now
        );
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        // Nhân viên bấm lại đúng lệnh cũ.
        let again = ok(&world, "north", "POST", "/orders", Some(body)).await;
        let other = ok(
            &world,
            "boss",
            "POST",
            "/orders",
            Some(entered("x", b, &shared, json!({"address": null, "shipping_fee_minor": null}))),
        )
        .await;
        assert_eq!(again["id"], placing["id"]);
        assert_eq!(again["number"], other["number"]);
        world.merge_tenant("acme-a", "acme", world.tree.root).await.unwrap();
    })
    .await
    .unwrap();
}

pub(super) async fn goods_shared(world: &World) -> String {
    goods_at(&world.app, "DV", 100_000, None, None, "service").await
}

/// Hai khách thuê cùng số đơn, cùng khoá nhân viên, cùng khoá trả tiền, cùng số chuyển khoản, cài đặt hai bên: gộp được. Rồi thêm từng thứ trùng một.
async fn gop(clash: &'static str) {
    {
        TestDatabase::run(async |test| {
            let world = world(test, false).await;
            let beta = world.tenant("beta").await.unwrap();
            let beta_root = root_of(beta.id());
            {
                let write = autoxide_testkit::all_tenants(beta.database()).begin_write().await.unwrap();
                OrgTree::insert_root(&write, beta.id()).await.unwrap();
                write.commit().await.unwrap();
            }
            let (_, pan, service) = shop(&world, "beta", beta_root, beta_root, "B").await;
            let orders = world.api::<dyn Orders>().unwrap();
            let bank = |name: &str| Some(json!({"bank_instructions": name, "tax_method": "per_line"}));
            ok(&world, "boss", "PUT", &format!("/orders/settings/{}", world.tree.root.as_uuid()), bank("ACME")).await;
            ok(&world, "beta", "PUT", &format!("/orders/settings/{}", beta_root.as_uuid()), bank("BETA")).await;
            let mut made = Vec::new();
            for (who, buyer, org, pan, service, tenant) in [
                ("boss", "lan", world.tree.a.as_uuid(), &world.pan, &world.service, &world.acme),
                ("beta", "beta-lan", beta_root.as_uuid(), &pan, &service, &beta),
            ] {
                let order = ok(&world, who, "POST", "/orders", Some(entered("1", org, pan, json!({"payment_method": "bank_transfer"})))).await;
                let pay = json!({"key": "1", "method": "bank_transfer", "amount_minor": 1_000, "reference": "FT1"});
                ok(&world, who, "POST", &format!("/orders/{}/payments", id(&order)), Some(pay)).await;
                // Người mua có tài khoản ở cả hai cửa hàng.
                let method = json!({"org_id": root_of(tenant.id()).as_uuid(), "method": {"name": "x", "fee_minor": 0, "pickup": true}});
                ok(&world, who, "POST", "/orders/shipping-methods", Some(method)).await;
                ok(&world, buyer, "POST", "/orders/cart/lines", Some(json!({"variant_id": service, "quantity": 1}))).await;
                let key = if clash == "khoá đặt của cùng người mua" { "gio-1".to_owned() } else { format!("gio-{who}") };
                let body = json!({"checkout_key": key, "expected_total_minor": 100_000, "name": "Lan", "phone": "0912345678", "payment_method": "fakepay"});
                let bought = ok(&world, buyer, "POST", "/orders/checkout", Some(body)).await["order"].clone();
                ok(&world, buyer, "POST", &format!("/orders/me/{}/pay", id(&bought)), Some(json!({}))).await;
                let (payment, amount) = *world.gateway.started.lock().unwrap().last().unwrap();
                let reference = if clash == "số giao dịch của cổng" { "TX1".to_owned() } else { format!("TX-{who}") };
                let outcome = PaymentOutcome::Paid { amount_minor: amount, currency: Currency::VND };
                orders.payment_result(tenant, "fakepay", PaymentResult::new(payment, &reference, outcome)).await.unwrap();
                made.push((order, bought));
            }
            assert_eq!(made[0].0["number"], made[1].0["number"]);
            // Thêm một đơn ở beta, và một lần đặt dở.
            let third = ok(&world, "beta", "POST", "/orders", Some(entered("3", beta_root.as_uuid(), &pan, json!({})))).await;
            let body = entered("4", beta_root.as_uuid(), &pan, json!({}));
            if clash == "đang đặt dở" {
                let placing = ok(&world, "beta", "POST", "/orders", Some(body.clone())).await;
                force!(beta, &placing, STATUS = status::PLACING.to_owned(), STOCK = stock::TO_HOLD.to_owned(), NUMBER = None, PLACED_AT = None);
            }
            world.merge_tenant("beta", "acme", world.tree.b).await.unwrap();
            drain(&world).await;
            let uri = format!("/orders?number={}", text(&third["number"]));
            let (_, page) = call(&world, "boss", "GET", &uri, None).await;
            assert_eq!(page["data"].as_array().unwrap().len(), 1);
            let (_, mine) = call(&world, "lan", "GET", "/orders/me", None).await;
            assert_eq!(mine["data"].as_array().unwrap().len(), 2);
            if clash == "đang đặt dở" {
                // Bấm lại đúng lệnh đang dở ở khách cũ: thành một đơn, một lần.
                let again = ok(&world, "boss", "POST", "/orders", Some(body.clone())).await;
                let same = ok(&world, "boss", "POST", "/orders", Some(body.clone())).await;
                assert_eq!(again["id"], same["id"]);
                pass(&world, Duration::from_mins(20)).await;
                assert_eq!(row(&world.acme, &again).await.unwrap().status, "pending");
            }
            // Cài đặt nút nào theo nút đó.
            let settings = ok(&world, "boss", "GET", &format!("/orders/settings/{}", beta_root.as_uuid()), None).await;
            assert_eq!(settings["effective"]["bank_instructions"], "BETA");
            audit_tenant(&world, &world.acme).await;
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn gop_khong() {
    gop("không").await;
}

#[tokio::test]
async fn gop_khoa_dat() {
    gop("khoá đặt của cùng người mua").await;
}

#[tokio::test]
async fn gop_ma_cong() {
    gop("số giao dịch của cổng").await;
}

#[tokio::test]
async fn gop_dat_do() {
    gop("đang đặt dở").await;
}

/// Khách vãng lai, hướng dẫn chuyển khoản, đơn mới chưa báo, hạn đơn sau khi tách.
#[tokio::test]
async fn tach_nguoi_mua_van_dung_duoc() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let (root, a) = (world.tree.root.as_uuid(), world.tree.a.as_uuid());
        ok(&world, "boss", "PUT", &format!("/orders/settings/{root}"), Some(json!({"bank_instructions": "NGAN HANG", "payment_hours": 72}))).await;
        ok(&world, "boss", "PUT", "/kernel/settings/content.sites", Some(json!({"value": json!({"a": {"org_id": a}}).to_string()}))).await;
        let method = json!({"org_id": root, "method": {"name": "x", "fee_minor": 0, "pickup": true}});
        let method = id(&ok(&world, "boss", "POST", "/orders/shipping-methods", Some(method)).await);
        let server = |tenant: &TenantContext| Principal::new(Uuid::from_u128(0x5e), Vec::<String>::new()).via_api_key(Uuid::from_u128(0x5e)).in_tenant(tenant.id());
        world.users().set("web", server(&world.acme));
        let cart = ok(&world, "web", "POST", "/orders/cart/lines?site=a", Some(json!({"variant_id": world.pan, "quantity": 1}))).await;
        let body = json!({"cart_key": cart["cart_key"], "checkout_key": "1", "expected_total_minor": 100_000, "name": "Ada", "email": "ada@example.com", "shipping_method": method, "payment_method": "bank_transfer"});
        let placed = ok(&world, "web", "POST", "/orders/checkout?site=a", Some(body)).await;
        let named = json!({"number": placed["order"]["number"], "access_key": placed["access_key"]});
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        world.users().set("web-north", server(&north));
        refused(&world, "web", "POST", "/orders/guest/view", Some(named.clone()), (404, "orders.order_not_found")).await;
        ok(&world, "web-north", "POST", "/orders/guest/view", Some(named.clone())).await;
        world.clock().advance(Duration::from_mins(7));
        drain(&world).await;
        pass(&world, Duration::from_days(4)).await;
        let shown = ok(&world, "web-north", "POST", "/orders/guest/view", Some(named)).await;
        assert_eq!(shown["status"], "cancelled");
    })
    .await
    .unwrap();
}

/// Đối chứng: việc dở ở một khách thuê thường, và ở khách thuê vừa nhận một khách khác, có được job đối soát làm không.
#[tokio::test]
async fn doi_soat_sau_gop() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let beta = world.tenant("beta").await.unwrap();
        let write = autoxide_testkit::all_tenants(beta.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, beta.id()).await.unwrap();
        write.commit().await.unwrap();
        let a = world.tree.a.as_uuid();
        for (n, merge) in [(1, false), (2, true)] {
            if merge {
                world.merge_tenant("beta", "acme", world.tree.b).await.unwrap();
            }
            let order = ok(
                &world,
                "boss",
                "POST",
                "/orders",
                Some(entered(&format!("o{n}"), a, &world.pan, json!({}))),
            )
            .await;
            let kept = ok(
                &world,
                "boss",
                "POST",
                "/orders",
                Some(entered(&format!("k{n}"), a, &world.pan, json!({}))),
            )
            .await;
            force!(
                world.acme,
                &order,
                STATUS = status::PLACING.to_owned(),
                STOCK = stock::TO_HOLD.to_owned(),
                NUMBER = None,
                PLACED_AT = None
            );
            force!(
                world.acme,
                &kept,
                STATUS = status::CANCELLED.to_owned(),
                EXPIRES_AT = None,
                STOCK = stock::TO_RELEASE.to_owned()
            );
            pass(&world, Duration::from_mins(20)).await;
            assert_eq!(row(&world.acme, &order).await.map(|row| row.stock), None);
            assert_eq!(row(&world.acme, &kept).await.unwrap().stock, "released");
        }
    })
    .await
    .unwrap();
}

/// Đơn của người mua CÓ tài khoản đi theo nhánh: tài khoản người mua (không vai trò ở nhánh) thì core để lại khách cũ. Người mua phải còn đường mở đơn.
#[tokio::test]
async fn tach_don_cua_nguoi_mua_co_tai_khoan() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let a = world.tree.a.as_uuid();
        ok(&world, "boss", "PUT", "/kernel/settings/content.sites", Some(json!({"value": json!({"a": {"org_id": a}}).to_string()}))).await;
        ok(&world, "lan", "POST", "/orders/cart/lines?site=a", Some(json!({"variant_id": world.service, "quantity": 1}))).await;
        let body = json!({"checkout_key": "1", "expected_total_minor": 100_000, "name": "Lan", "phone": "0912345678", "email": "lan@example.com", "payment_method": "cod"});
        let order = ok(&world, "lan", "POST", "/orders/checkout?site=a", Some(body)).await["order"].clone();
        let mine = format!("/orders/me/{}", id(&order));
        ok(&world, "lan", "GET", &mine, None).await;
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        refused(&world, "lan", "GET", &mine, None, (404, "orders.order_not_found")).await;
        let mailer = world.api::<FakeMailer>().unwrap();
        world.api::<Unknown>().unwrap().0.lock().unwrap().push((north.id(), Uuid::from_u128(LAN)));
        mailer.clear();
        for step in ["confirm", "ship"] {
            ok(&world, "north", "POST", &format!("/orders/{}/{step}", id(&order)), Some(json!({}))).await;
        }
        drain(&world).await;
        // Bước kế tiếp mang theo thư có mã mở đơn, một lần; mã đó mở được đơn ở khách mới, không ở khách cũ.
        let mails = mailer.sent();
        assert!(mails.iter().all(|mail| mail.to == "lan@example.com"));
        let subjects: Vec<&str> = mails.iter().map(|mail| mail.subject.as_str()).collect();
        assert_eq!(subjects.len(), 3, "{subjects:?}");
        let number = text(&order["number"]);
        let key = mails.iter().flat_map(|mail| mail.text.split_whitespace()).find(|word| word.len() == 64);
        let named = json!({"number": number, "access_key": key.unwrap()});
        let web = Principal::new(Uuid::from_u128(0x5e), Vec::<String>::new()).via_api_key(Uuid::from_u128(0x5e));
        world.users().set("web", web.clone().in_tenant(world.acme.id()));
        world.users().set("web-north", web.in_tenant(north.id()));
        let shown = ok(&world, "web-north", "POST", "/orders/guest/view", Some(named.clone())).await;
        assert_eq!(shown["status"], "shipped");
        refused(&world, "web", "POST", "/orders/guest/view", Some(named), (404, "orders.order_not_found")).await;
    })
    .await
    .unwrap();
}

/// Kho tổng ở lại: đơn đã nhận, đơn đã giao rồi quay về, hàng trả của nhánh đã tách.
#[tokio::test]
async fn tach_kho_o_lai_don_di() {
    TestDatabase::run(async |test| {
        let world = world(test, true).await;
        let a = world.tree.a.as_uuid();
        let make = async |key: &str, steps: &[&str]| {
            let order = ok(&world, "boss", "POST", "/orders", Some(entered(key, a, &world.pan, json!({})))).await;
            for step in steps {
                ok(&world, "boss", "POST", &format!("/orders/{}/{step}", id(&order)), Some(json!({}))).await;
            }
            order
        };
        let confirmed = make("1", &["confirm"]).await;
        let shipped = make("2", &["confirm", "ship"]).await;
        let delivered = make("3", &["confirm", "ship", "deliver"]).await;
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        ok(&world, "north", "POST", &format!("/orders/{}/undeliver", id(&shipped)), Some(json!({"restock": true}))).await;
        let part = ok(&world, "north", "GET", &format!("/orders/{}", id(&delivered)), None).await["lines"][0]["parts"][0]["id"].clone();
        let ask = json!({"order_id": delivered["id"], "key": "1", "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
        let back = ok(&world, "north", "POST", "/orders/returns", Some(ask)).await;
        ok(&world, "north", "POST", &format!("/orders/returns/{}/receive", id(&back)), Some(json!({}))).await;
        pass(&world, Duration::from_mins(20)).await;
        // Đơn đang giữ hàng ở kho không sang cùng: báo thiếu ngay, không đợi tới lúc bấm giao. Hàng quay về thì nhập kho bằng tay.
        for (order, status, stock) in [(&confirmed, "confirmed", "short"), (&shipped, "cancelled", "committed"), (&delivered, "delivered", "committed")] {
            let seen = ok(&world, "north", "GET", &format!("/orders/{}", id(order)), None).await;
            assert_eq!((&seen["status"], &seen["stock"]), (&json!(status), &json!(stock)));
        }
        let read = north.db().read_latest();
        let back = read.find::<Return>().one().await.unwrap().unwrap();
        assert_eq!((back.status.as_str(), back.stock.as_str()), ("received", "none"));
        let notifier = world.api::<FakeNotifier>().unwrap();
        let short = notifier.sent_to(north.id()).into_iter().filter(|one| one.kind == "orders.stock_short");
        assert_eq!(short.count(), 1);
    })
    .await
    .unwrap();
}

/// Hàng của GỐC (cả chuỗi bán chung), kho tổng ở gốc: đơn đã nhận, đã trả tiền, đi theo nhánh. Bấm giao không được thì phải còn huỷ và hoàn tiền được.
#[tokio::test]
async fn tach_hang_chung_don_khong_ket() {
    TestDatabase::run(async |test| {
        let world = world(test, true).await;
        let (root, a) = (world.tree.root.as_uuid(), world.tree.a.as_uuid());
        ok(&world, "boss", "PUT", &format!("/orders/settings/{root}"), Some(json!({"bank_instructions": "NGAN HANG"}))).await;
        let make = async |key: &str| {
            let order = ok(&world, "boss", "POST", "/orders", Some(entered(key, a, &world.pan, json!({"payment_method": "bank_transfer"})))).await;
            let pay = json!({"key": "1", "method": "bank_transfer", "amount_minor": 100_000, "reference": format!("FT{key}")});
            ok(&world, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(pay)).await;
            order
        };
        let (order, control, waiting) = (make("1").await, make("2").await, make("3").await);
        for order in [&order, &control] {
            ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(order)), None).await;
        }
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        // Đối chứng: đơn y hệt, chưa ai bấm giao, thì huỷ và hoàn được.
        ok(&world, "north", "POST", &format!("/orders/{}/cancel", id(&control)), Some(json!({"reason": "cannot_deliver"}))).await;
        let refund = json!({"key": "1", "method": "bank_transfer", "amount_minor": 100_000});
        ok(&world, "north", "POST", &format!("/orders/{}/refunds", id(&control)), Some(refund.clone())).await;
        // Bấm giao: nói rõ là không có hàng, và đơn còn huỷ, hoàn được.
        let uri = format!("/orders/{}", id(&order));
        refused(&world, "north", "POST", &format!("{uri}/ship"), Some(json!({})), (409, "orders.goods_not_held")).await;
        assert_eq!(row(&north, &order).await.unwrap().stock, "short");
        ok(&world, "north", "POST", &format!("{uri}/hold-goods"), None).await;
        assert_eq!(row(&north, &order).await.unwrap().stock, "short");
        ok(&world, "north", "POST", &format!("{uri}/cancel"), Some(json!({"reason": "cannot_deliver"}))).await;
        ok(&world, "north", "POST", &format!("{uri}/refunds"), Some(refund)).await;
        // Đơn không ai bấm gì cũng được báo.
        pass(&world, Duration::from_mins(20)).await;
        assert_eq!(row(&north, &waiting).await.unwrap().stock, "short");
        let uri = format!("/orders/{}/confirm", id(&waiting));
        refused(&world, "north", "POST", &uri, None, (409, "orders.goods_not_held")).await;
    })
    .await
    .unwrap();
}

/// Hàng của gốc, kho của nhánh: kho đi cùng nhánh, hàng thì không.
#[tokio::test]
async fn tach_hang_chung_kho_nhanh() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let a = world.tree.a.as_uuid();
        let shared = goods_at(&world, "CHUNG", 100_000, None, None, "physical").await;
        let receipt = json!({"warehouse_id": world.house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": shared, "quantity": 20}]});
        ok(&world, "boss", "POST", "/inventory/movements", Some(receipt)).await;
        let make = async |key: &str, steps: &[&str]| {
            let order = ok(&world, "boss", "POST", "/orders", Some(entered(key, a, &shared, json!({})))).await;
            for step in steps {
                ok(&world, "boss", "POST", &format!("/orders/{}/{step}", id(&order)), Some(json!({}))).await;
            }
            order
        };
        let pending = make("1", &[]).await;
        let confirmed = make("2", &["confirm"]).await;
        let shipped = make("3", &["confirm", "ship"]).await;
        let delivering = make("4", &["confirm", "ship"]).await;
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        for (order, steps) in [(&pending, vec!["confirm", "ship"]), (&confirmed, vec!["ship", "deliver"]), (&shipped, vec!["undeliver"]), (&delivering, vec!["deliver"])] {
            for step in steps {
                let body = if step == "undeliver" { json!({"restock": true}) } else { json!({}) };
                ok(&world, "north", "POST", &format!("/orders/{}/{step}", id(order)), Some(body)).await;
            }
        }
        for _ in 0..3 {
            pass(&world, Duration::from_mins(20)).await;
        }
        audit_tenant(&world, &north).await;
        assert_eq!(stock_in(&world, "north", &world.house, &shared).await, (17, 0, 17));
    })
    .await
    .unwrap();
}
