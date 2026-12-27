//! Module khác cắm vào: cổng thanh toán, giảm giá, phí giao giả, đăng ký như một module thật đứng sau `orders`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use modules_money::Discount;

use super::*;
use crate::api::{
    AppliedDiscount, DiscountAnswer, DiscountOffer, DiscountQuery, DiscountUse, Discounts, Orders,
    PaymentRequest, PaymentStart, Payments, RefundOutcome, RefundRequest, ShippingQuery,
    ShippingRate, ShippingRates,
};

/// Cổng thanh toán giả: ghi lại mọi lệnh, trả lời theo cờ.
#[derive(Default)]
pub(super) struct FakeGateway {
    pub started: Mutex<Vec<(Uuid, i64)>>,
    pub refunded: Mutex<Vec<(Uuid, i64, String)>>,
    /// Lần hoàn kế tiếp lỗi mạng: không biết đối tác đã nhận hay chưa.
    pub broken: AtomicBool,
    pub refuses: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl Payments for FakeGateway {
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
        Ok(PaymentStart::at(format!("https://pay.example.com/{}", request.payment_id)))
    }

    async fn refund(
        &self,
        _: &TenantContext,
        request: RefundRequest<'_>,
    ) -> Result<RefundOutcome, Error> {
        let asked = (request.refund_id, request.amount_minor, request.payment_reference.to_owned());
        self.refunded.lock().unwrap().push(asked);
        if self.broken.swap(false, Ordering::SeqCst) {
            return Err(Error::internal("the partner did not answer"));
        }
        if self.refuses.load(Ordering::SeqCst) {
            return Ok(RefundOutcome::Refused);
        }
        Ok(RefundOutcome::Refunded { reference: format!("R{}", request.refund_id.simple()) })
    }
}

/// Lỗi riêng của module giảm giá đi thẳng tới người mua. Ở đây mượn một mã có sẵn.
fn no_code() -> Error {
    Error::conflict("orders.no_discount_codes", "This shop has no discount codes.")
}

/// Mã `GIAM10K` giảm 10.000 đ, dùng được `left` lần.
#[derive(Default)]
pub(super) struct FakeDiscounts {
    pub left: Mutex<i64>,
    pub used: Mutex<Vec<Uuid>>,
}

#[autoxide_kernel::async_trait]
impl Discounts for FakeDiscounts {
    async fn offers(
        &self,
        _: &TenantContext,
        query: DiscountQuery<'_>,
    ) -> Result<DiscountAnswer, Error> {
        let mut offers = Vec::new();
        for code in query.codes {
            if code == "GIAM10K" {
                let amount = modules_money::Money::new(10_000, query.currency);
                let discount = Discount::amount(amount).map_err(Error::internal)?;
                offers.push(DiscountOffer::new("Giảm 10.000 đ", discount).with_code(code.clone()));
            } else if !query.preview {
                return Err(no_code());
            }
        }
        Ok(DiscountAnswer::new(offers))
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

    async fn take(
        &self,
        _: &TenantContext,
        order_id: Uuid,
        _: DiscountUse<'_>,
    ) -> Result<(), Error> {
        let (mut left, mut used) = (self.left.lock().unwrap(), self.used.lock().unwrap());
        if used.contains(&order_id) {
            return Ok(());
        }
        if *left == 0 {
            return Err(no_code());
        }
        *left -= 1;
        used.push(order_id);
        Ok(())
    }

    async fn release(&self, _: &TenantContext, order_id: Uuid) -> Result<(), Error> {
        let (mut left, mut used) = (self.left.lock().unwrap(), self.used.lock().unwrap());
        if let Some(at) = used.iter().position(|one| *one == order_id) {
            used.remove(at);
            *left += 1;
        }
        Ok(())
    }
}

/// Phí theo số món.
struct FakeRates;

#[autoxide_kernel::async_trait]
impl ShippingRates for FakeRates {
    async fn rates(
        &self,
        _: &TenantContext,
        query: ShippingQuery<'_>,
    ) -> Result<Vec<ShippingRate>, Error> {
        let count: i64 = query.goods.iter().map(|(_, count)| count).sum();
        Ok(vec![ShippingRate::new("nhanh", "Giao nhanh", 7_000 * count)])
    }
}

#[derive(Clone, Default)]
pub(super) struct Fakes {
    pub gateway: Arc<FakeGateway>,
    pub discounts: Arc<FakeDiscounts>,
}

struct FakeModule(Fakes);

impl Module for FakeModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("fakepay", "Plugs of other modules, for tests.").depends_on(["orders"])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let orders = context.require::<dyn Orders>()?;
        orders.plug_payments(self.0.gateway.clone())?;
        orders.plug_discounts(self.0.discounts.clone())?;
        orders.plug_shipping(Arc::new(FakeRates))?;
        // Cắm hai lần, hay lấy tên của cách trả tiền có sẵn, là lỗi lúc khởi động chứ không lặng lẽ đè lên nhau.
        assert!(orders.plug_payments(self.0.gateway.clone()).is_err());
        assert!(orders.plug_shipping(Arc::new(FakeRates)).is_err());
        assert!(orders.plug_discounts(self.0.discounts.clone()).is_err());
        Ok(())
    }
}

pub(super) async fn plugged(test: &TestDatabase) -> (Store, Fakes) {
    let fakes = Fakes::default();
    let app = people(builder(test).module(FakeModule(fakes.clone()))).build().await.unwrap();
    (stock_up(app).await, fakes)
}

/// Phí và giảm giá lấy từ module đã cắm; mã dùng hết thì không thành đơn và không giữ hàng.
#[tokio::test]
async fn phi_va_ma_giam_gia_cua_module_khac() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        *fakes.discounts.left.lock().unwrap() = 1;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let change = json!({"shipping_method": "nhanh", "discount_codes": [" GIAM10K ", "GIAM10K"]});
        let (order, _) = store.guest_buys(&[(&pan, 2)], change.clone()).await;
        let amounts = &order["amounts"];
        assert_eq!((minor(amounts, "discount_minor"), minor(amounts, "shipping_minor")), (10_000, 14_000));
        assert_eq!(minor(amounts, "total_minor"), 220_000);
        assert_eq!(order["discounts"], json!([{"source": "offer", "code": "GIAM10K", "with_code": true, "label": "Giảm 10.000 đ", "amount_minor": 10_000, "on_shipping": false, "explanation": null, "points": null}]));
        assert_eq!(*fakes.discounts.used.lock().unwrap(), [uuid(&id(&order))]);
        // Lần dùng thứ hai: mã đã hết.
        let cart = store.guest_cart(&[(&pan, 2)]).await;
        let mut body = store.order("k", 220_000);
        merge(&mut body, change);
        body["cart_key"] = json!(cart);
        let expected = (409, "orders.no_discount_codes");
        refused(&store, "", "POST", "/orders/checkout", Some(body.clone()), expected).await;
        assert_eq!(store.stock_of(&pan).await, (9, 2, 7));
        // Thiếu hàng: lượt dùng mã được trả lại.
        *fakes.discounts.left.lock().unwrap() = 1;
        let tenant = store.default_tenant();
        let inventory = store.api::<dyn Inventory>().unwrap();
        let lines = [inventory::api::Quantity { variant_id: uuid(&pan), quantity: 7 }];
        let request = inventory::api::HoldRequest::new(HoldKey::new("kho", "1"), root(&store), &lines);
        let held = inventory.hold(&tenant, Actor::system(), request).await.unwrap();
        assert!(matches!(held, inventory::api::Held::Held(_)));
        let expected = (409, "orders.not_enough_stock");
        refused(&store, "", "POST", "/orders/checkout", Some(body.clone()), expected).await;
        assert_eq!((*fakes.discounts.left.lock().unwrap(), fakes.discounts.used.lock().unwrap().len()), (1, 1));
        inventory.release(&tenant, Actor::system(), HoldKey::new("kho", "1")).await.unwrap();
        ok(&store, "", "POST", "/orders/checkout", Some(body)).await;
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}
