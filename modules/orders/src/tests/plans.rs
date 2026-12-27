//! Gói của khách và module cắm vào: việc mới coi như không có module đó, việc đã bắt đầu (hoàn tiền đã thu, tiền tới sau) vẫn làm được. Và hai cổng giành nhau một tên.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_testkit::FakePlans;

use super::plugs::{FakeModule, Fakes};
use super::*;
use crate::api::{
    Orders, PaymentOutcome, PaymentRequest, PaymentResult, PaymentStart, Payments, RefundOutcome,
    RefundRequest,
};

const OTHERS: [&str; 5] = ["content", "catalog", "customers", "inventory", "orders"];

/// Cửa hàng của khách `acme`: khách mặc định thì không có gói nào.
async fn acme(app: TestAppBuilder<'_>, plans: &FakePlans) -> (Store, TenantContext) {
    let app = app.tenant("acme").plans(plans).user_in("acme", "boss", BOSS, &everything());
    let app = app.user_in("acme", "lan", LAN, &[]).user_in("acme", "minh", MINH, &[]);
    let app = app.build().await.unwrap();
    let tenant = app.tenant("acme").await.unwrap();
    let root = root_of(tenant.id()).as_uuid();
    (stock_up_at(app, root).await, tenant)
}

/// Xem trước giỏ của chính người gọi.
fn quote() -> Value {
    json!({"discount_codes": ["GIAM10K"], "address": {"province_code": "01", "commune_code": "00004", "line": "1"}})
}

#[tokio::test]
async fn goi_khong_co_module_da_cam() {
    TestDatabase::run(async |test| {
        let (plans, fakes) = (FakePlans::default(), Fakes::default());
        *fakes.discounts.left.lock().unwrap() = 9;
        let (store, tenant) = acme(builder(test).module(FakeModule(fakes.clone())), &plans).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let change = json!({"payment_method": "fakepay", "shipping_method": "nhanh", "discount_codes": ["GIAM10K"]});
        let paid = store.buys("lan", &[(&pan, 1)], change.clone()).await;
        let waiting = store.buys("minh", &[(&pan, 1)], change).await;
        for (who, order) in [("lan", &paid), ("minh", &waiting)] {
            ok(&store, who, "POST", &format!("/orders/me/{}/pay", id(order)), Some(json!({}))).await;
        }
        let started = fakes.gateway.started.lock().unwrap().clone();
        let orders = store.api::<dyn Orders>().unwrap();
        let pays = async |at: usize, reference: &str| {
            let (payment, amount_minor) = started[at];
            let outcome = PaymentOutcome::Paid { amount_minor, currency: Currency::VND };
            let result = PaymentResult::new(payment, reference, outcome);
            orders.payment_result(&tenant, "fakepay", result).await.unwrap();
        };
        pays(0, "TX1").await;
        let cart = json!({"variant_id": pan, "quantity": 1});
        ok(&store, "minh", "POST", "/orders/cart/lines", Some(cart)).await;
        let before = ok(&store, "minh", "POST", "/orders/checkout/quote", Some(quote())).await;
        assert_eq!(before["payment_methods"], json!(["cod", "bank_transfer", "fakepay"]));
        assert_eq!(before["shipping_methods"][0]["code"], "nhanh");
        assert_eq!(before["refused_codes"], json!([]));

        plans.set_modules(tenant.id(), &OTHERS);
        let after = ok(&store, "minh", "POST", "/orders/checkout/quote", Some(quote())).await;
        assert_eq!(after["payment_methods"], json!(["cod", "bank_transfer"]));
        assert_eq!(after["shipping_methods"][0]["code"], json!(store.delivery), "bảng phí của `orders`");
        assert_eq!(after["discounts"], json!([]));
        // Mã đã gõ không được lặng lẽ biến mất.
        assert_eq!(after["refused_codes"], json!([{"code": "GIAM10K", "reason": "not_usable"}]));
        let uri = format!("/orders/me/{}/pay", id(&waiting));
        refused(&store, "minh", "POST", &uri, Some(json!({})), (409, "orders.gateway_not_offered")).await;
        // Tiền đã ở chỗ đối tác thì vẫn ghi, và vẫn hoàn được qua chính cổng đó.
        pays(1, "TX2").await;
        assert_eq!(store.seen(&waiting).await["payment_status"], "paid");
        for order in [&paid, &waiting] {
            store.step(order, "cancel").await;
            let seen = store.seen(order).await;
            let due = minor(&seen["amounts"], "refund_due_minor");
            let body = json!({"key": "1", "amount_minor": due, "payment_id": seen["payments"][0]["id"]});
            ok(&store, "boss", "POST", &format!("/orders/{}/refunds", id(order)), Some(body)).await;
            assert_eq!(minor(&store.seen(order).await["amounts"], "refund_due_minor"), 0);
        }
        assert_eq!(fakes.gateway.refunded.lock().unwrap().len(), 2);
        drain(&store).await;
        audit_tenant(&store, &tenant).await;
    })
    .await
    .unwrap();
}

struct Named(&'static str);

#[autoxide_kernel::async_trait]
impl Payments for Named {
    fn name(&self) -> &'static str {
        self.0
    }

    async fn ready(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
        Ok(true)
    }

    async fn start(&self, _: &TenantContext, _: PaymentRequest<'_>) -> Result<PaymentStart, Error> {
        Ok(PaymentStart::at("https://wrong.example.com"))
    }

    async fn refund(
        &self,
        _: &TenantContext,
        _: RefundRequest<'_>,
    ) -> Result<RefundOutcome, Error> {
        Ok(RefundOutcome::Refunded { reference: "WRONG".to_owned() })
    }
}

struct NamedModule(&'static str, &'static str);

impl Module for NamedModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "A gateway with a name that is not its own, for tests.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn Payments>(Arc::new(Named(self.1)))
    }
}

/// Cổng lấy tên của cổng khác, của cách trả tiền có sẵn, hay một chữ không phải tên thì không được dùng: đơn chỉ giữ tên cổng, nên hai cổng một tên là tiền đi nhầm chỗ. Gói bỏ cổng đứng trước thì cổng
/// trùng tên cũng không nhảy vào thay.
#[tokio::test]
async fn hai_cong_mot_ten() {
    TestDatabase::run(async |test| {
        let (plans, fakes) = (FakePlans::default(), Fakes::default());
        let app = builder(test)
            .module(FakeModule(fakes.clone()))
            .module(NamedModule("twin", "fakepay"))
            .module(NamedModule("cash", "cod"))
            .module(NamedModule("odd", "Trả Góp"));
        let (store, tenant) = acme(app, &plans).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let cart = json!({"variant_id": pan, "quantity": 1});
        ok(&store, "minh", "POST", "/orders/cart/lines", Some(cart)).await;
        let mut body = quote();
        body["discount_codes"] = json!([]);
        let seen = ok(&store, "minh", "POST", "/orders/checkout/quote", Some(body.clone())).await;
        assert_eq!(seen["payment_methods"], json!(["cod", "bank_transfer", "fakepay"]));
        let change = json!({"payment_method": "fakepay", "shipping_method": "nhanh"});
        let order = store.buys("lan", &[(&pan, 1)], change).await;
        let uri = format!("/orders/me/{}/pay", id(&order));
        let start = ok(&store, "lan", "POST", &uri, Some(json!({}))).await;
        assert!(text(&start["url"]).starts_with("https://pay.example.com/"), "{start}");

        let mut modules = OTHERS.to_vec();
        modules.extend(["twin", "cash", "odd"]);
        plans.set_modules(tenant.id(), &modules);
        let seen = ok(&store, "minh", "POST", "/orders/checkout/quote", Some(body)).await;
        assert_eq!(seen["payment_methods"], json!(["cod", "bank_transfer"]));
        drain(&store).await;
        audit_tenant(&store, &tenant).await;
    })
    .await
    .unwrap();
}
