//! Gói mất `promotions` giữa lúc đặt mà lần đặt hỏng, và cả vòng đời đơn sau khi gói mất.
use std::sync::Mutex;

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_testkit::FakePlans;
use orders::api::{ShippingQuery, ShippingRate, ShippingRates};

use super::*;

const WITHOUT: [&str; 6] = ["content", "catalog", "customers", "inventory", "orders", "rates"];
const WITH: [&str; 7] =
    ["content", "catalog", "customers", "inventory", "orders", "rates", "promotions"];

/// Hỏi phí giao xong thì gói mất `promotions`.
#[derive(Default)]
struct Losing(Mutex<Option<FakePlans>>);

#[autoxide_kernel::async_trait]
impl ShippingRates for Losing {
    async fn ready(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
        Ok(true)
    }
    async fn rates(
        &self,
        tenant: &TenantContext,
        _: ShippingQuery<'_>,
    ) -> Result<Vec<ShippingRate>, Error> {
        if let Some(plans) = self.0.lock().unwrap().take() {
            plans.set_modules(tenant.id(), &WITHOUT);
        }
        Ok(vec![ShippingRate::new("fast", "Fast", 30_000)])
    }
}

struct Rates(Arc<Losing>);

impl Module for Rates {
    fn manifest(&self) -> Manifest {
        Manifest::new("rates", "Delivery fees for a test.").depends_on(["orders"])
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn ShippingRates>(self.0.clone())
    }
}

#[tokio::test]
async fn goi_mat_roi_dat_hong_va_ca_vong_doi() {
    TestDatabase::run(async |test| {
        let (losing, plans) = (Arc::new(Losing::default()), FakePlans::default());
        let app = builder(test)
            .module(Rates(losing.clone()))
            .plans(&plans)
            .tenant("acme")
            .user_in("acme", "boss", BOSS, &everything())
            .build()
            .await
            .unwrap();
        app.clock().set(at(OPENING));
        let acme = app.tenant("acme").await.unwrap();
        plans.set_modules(acme.id(), &WITH);
        let root = root_of(acme.id()).as_uuid();
        settle_in(&app, root, json!({})).await;
        let (_, goods) = goods_at(&app, "CHAO", 100_000, None, json!({})).await;
        let house = json!({"code": "A", "name": "Kho A", "org_id": root});
        let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
        let stock = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": goods, "quantity": 5}]});
        ok(&app, "boss", "POST", "/inventory/movements", Some(stock)).await;
        let program = runs_at(&app, root, json!({"max_uses": 3})).await;
        let ship = json!({"trigger": "code", "max_uses": 3, "benefit": {"kind": "shipping_percent", "percent": "50"}});
        let ship = runs_at(&app, root, ship).await;
        let code = json!({"program_id": ship, "code": "NUAPHI", "terms": {"max_uses": 3}});
        ok(&app, "boss", "POST", "/promotions/codes", Some(code)).await;
        let body = |key: &str, count: i64| {
            json!({"key": key, "org_id": root, "name": "A", "phone": "0912345678", "shipping_method": "fast", "discount_codes": ["NUAPHI"],
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": goods, "quantity": count}],
                "payment_method": "cod"})
        };
        let used = async || {
            plans.set_modules(acme.id(), &WITH);
            let mut found = Vec::new();
            for one in [&program, &ship] {
                let seen = ok(&app, "boss", "GET", &format!("/promotions/programs/{one}"), None).await;
                found.push(minor(&seen, "used_count"));
            }
            found
        };
        // Thiếu hàng: lần đặt lấy lượt rồi phải trả, trong lúc gói đã mất module.
        *losing.0.lock().unwrap() = Some(plans.clone());
        let (status, _) = call(&app, "boss", "POST", "/orders", Some(body("thieu", 50))).await;
        assert!(status.as_u16() >= 400);
        assert_eq!(used().await, [0, 0], "lượt của lần đặt hỏng bị kẹt");

        // Ba đơn lúc gói còn; gói mất rồi mới giao, trả một phần, huỷ.
        let mut made = Vec::new();
        for key in ["1", "2", "3"] {
            made.push(id(&ok(&app, "boss", "POST", "/orders", Some(body(key, 1))).await));
        }
        assert_eq!(used().await, [3, 3]);
        plans.set_modules(acme.id(), &WITHOUT);
        for step in ["confirm", "ship", "deliver"] {
            ok(&app, "boss", "POST", &format!("/orders/{}/{step}", made[0]), Some(json!({}))).await;
        }
        let seen = ok(&app, "boss", "GET", &format!("/orders/{}", made[0]), None).await;
        let part = &seen["lines"][0]["parts"][0]["id"];
        let back = json!({"order_id": made[0], "key": "r", "reason": "damaged", "lines": [{"part_id": part, "quantity": 1}]});
        let back = id(&ok(&app, "boss", "POST", "/orders/returns", Some(back)).await);
        ok(&app, "boss", "POST", &format!("/orders/returns/{back}/approve"), Some(json!({}))).await;
        ok(&app, "boss", "POST", &format!("/orders/{}/cancel", made[1]), Some(json!({"reason": "other"}))).await;
        // Gọi lại lệnh nhập đơn cũ khi gói đã mất: vẫn là đơn cũ, không phải lỗi mã.
        let again = ok(&app, "boss", "POST", "/orders", Some(body("3", 1))).await;
        assert_eq!(id(&again), made[2]);
        pass(&app, Duration::from_hours(3)).await;
        plans.set_modules(acme.id(), &WITH);
        pass(&app, Duration::from_hours(25)).await;
        audit_tenant(&acme).await;
        assert_eq!(used().await, [2, 2], "một đơn huỷ lúc gói mất: lượt của nó phải về");
    })
    .await
    .unwrap();
}
