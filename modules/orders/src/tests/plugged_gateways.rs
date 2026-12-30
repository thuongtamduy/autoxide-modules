//! Cổng thanh toán cắm vào: hai cổng giành nhau một tên, và module cổng không còn trong chương trình khi đơn còn dở.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::module::{Manifest, Module, StartContext};

use super::plugs::{FakeModule, Fakes, plugged};
use super::*;
use crate::api::{
    Orders, PaymentOutcome, PaymentRequest, PaymentResult, PaymentStart, Payments, RefundOutcome,
    RefundRequest,
};

/// Xem trước giỏ của chính người gọi.
fn quote(codes: &[&str]) -> Value {
    json!({"discount_codes": codes, "address": {"province_code": "01", "commune_code": "00004", "line": "1"}})
}

/// Chương trình dựng lại không còn module cắm vào: việc mới coi như không có nó, tiền tới sau vẫn được ghi, và hoàn bằng cách khác được.
#[tokio::test]
async fn thao_module_da_cam() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        *fakes.discounts.left.lock().unwrap() = 9;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let change = json!({"payment_method": "fakepay", "shipping_method": "nhanh", "discount_codes": ["GIAM10K"]});
        let waiting = store.buys("minh", &[(&pan, 1)], change).await;
        let uri = format!("/orders/me/{}/pay", id(&waiting));
        ok(&store, "minh", "POST", &uri, Some(json!({}))).await;
        let (payment, amount_minor) = fakes.gateway.started.lock().unwrap()[0];
        let cart = json!({"variant_id": pan, "quantity": 1});
        ok(&store, "minh", "POST", "/orders/cart/lines", Some(cart)).await;
        let body = Some(quote(&["GIAM10K"]));
        let before = ok(&store, "minh", "POST", "/orders/checkout/quote", body.clone()).await;
        assert_eq!(before["payment_methods"], json!(["cod", "bank_transfer", "fakepay"]));
        assert_eq!(before["shipping_methods"][0]["code"], "nhanh");
        assert_eq!(before["refused_codes"], json!([]));

        let Store { house, delivery, pickup, app } = store;
        drop(app);
        let app = people(builder(test)).build().await.unwrap();
        app.clock().set(at("2026-12-20T03:05:00Z"));
        let store = Store { app, house, delivery, pickup };
        let after = ok(&store, "minh", "POST", "/orders/checkout/quote", body).await;
        assert_eq!(after["payment_methods"], json!(["cod", "bank_transfer"]));
        assert_eq!(after["shipping_methods"][0]["code"], json!(store.delivery), "bảng phí của `orders`");
        assert_eq!(after["discounts"], json!([]));
        // Mã đã gõ không được lặng lẽ biến mất.
        assert_eq!(after["refused_codes"], json!([{"code": "GIAM10K", "reason": "not_usable"}]));
        let gone = (409, "orders.gateway_not_offered");
        refused(&store, "minh", "POST", &uri, Some(json!({})), gone).await;
        // Tiền đã ở chỗ đối tác thì vẫn ghi.
        let outcome = PaymentOutcome::Paid { amount_minor, currency: Currency::VND };
        let orders = store.api::<dyn Orders>().unwrap();
        let result = PaymentResult::new(payment, "TX1", outcome);
        orders.payment_result(&store.default_tenant(), "fakepay", result).await.unwrap();
        assert_eq!(store.seen(&waiting).await["payment_status"], "paid");
        store.step(&waiting, "cancel").await;
        let seen = store.seen(&waiting).await;
        let due = minor(&seen["amounts"], "refund_due_minor");
        let uri = format!("/orders/{}/refunds", id(&waiting));
        let through = json!({"key": "1", "amount_minor": due, "payment_id": seen["payments"][0]["id"]});
        refused(&store, "boss", "POST", &uri, Some(through), gone).await;
        let by_hand = json!({"key": "2", "method": "bank_transfer", "amount_minor": due, "payment_id": seen["payments"][0]["id"]});
        ok(&store, "boss", "POST", &uri, Some(by_hand)).await;
        assert_eq!(minor(&store.seen(&waiting).await["amounts"], "refund_due_minor"), 0);
        drain(&store).await;
        audit(&store).await;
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

/// Cổng lấy tên của cổng khác, của cách trả tiền có sẵn, hay một chữ không phải tên thì không được dùng: đơn chỉ giữ tên cổng, nên hai cổng một tên là tiền đi nhầm chỗ.
#[tokio::test]
async fn hai_cong_mot_ten() {
    TestDatabase::run(async |test| {
        let fakes = Fakes::default();
        let app = builder(test)
            .module(FakeModule(fakes.clone()))
            .module(NamedModule("twin", "fakepay"))
            .module(NamedModule("cash", "cod"))
            .module(NamedModule("odd", "Trả Góp"));
        let store = stock_up(people(app).build().await.unwrap()).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let cart = json!({"variant_id": pan, "quantity": 1});
        ok(&store, "minh", "POST", "/orders/cart/lines", Some(cart)).await;
        let seen = ok(&store, "minh", "POST", "/orders/checkout/quote", Some(quote(&[]))).await;
        assert_eq!(seen["payment_methods"], json!(["cod", "bank_transfer", "fakepay"]));
        let change = json!({"payment_method": "fakepay", "shipping_method": "nhanh"});
        let order = store.buys("lan", &[(&pan, 1)], change).await;
        let uri = format!("/orders/me/{}/pay", id(&order));
        let start = ok(&store, "lan", "POST", &uri, Some(json!({}))).await;
        assert!(text(&start["url"]).starts_with("https://pay.example.com/"), "{start}");
        drain(&store).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}
