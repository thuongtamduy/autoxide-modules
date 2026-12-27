//! Gói của khách đổi (mất, hay có lại `promotions`) ở ĐÚNG lần hỏi gói thứ n, với mọi n, trong lúc đặt đơn, huỷ đơn.
use std::sync::Mutex;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;

use self::outside::{Entitlements, Limit, TenantAccess, TenantEntitlements};
use super::*;

/// `FakePlans` chỉ đổi được giữa hai lệnh; đổi giữa một lệnh thì phải tự làm bên trả lời gói.
#[cfg(test)]
mod outside {
    pub(super) use autoxide_kernel::unstable::entitlement::{
        Entitlements, Limit, TenantAccess, TenantEntitlements,
    };
}

#[derive(Default)]
struct State {
    has: bool,
    /// Số lần hỏi còn lại trước khi đổi; `None`: không đổi.
    left: Option<usize>,
}

struct Flip(Mutex<State>);

impl Flip {
    fn arm(&self, has: bool, after: Option<usize>) {
        *self.0.lock().unwrap() = State { has, left: after };
    }
    /// Đã đổi chưa.
    fn flipped(&self) -> bool {
        self.0.lock().unwrap().left.is_none()
    }
}

#[autoxide_kernel::async_trait]
impl Entitlements for Flip {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut state = self.0.lock().unwrap();
        match state.left {
            Some(0) => {
                state.left = None;
                state.has = !state.has;
            }
            Some(n) => state.left = Some(n - 1),
            None => {}
        }
        let mut plan = TenantEntitlements::limited(
            TenantAccess::Full,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        for name in ["content", "catalog", "customers", "inventory", "orders", "testkit"] {
            plan = plan.enable_module(name);
        }
        if state.has {
            plan = plan.enable_module("promotions");
        }
        Ok(Arc::new(plan))
    }
    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn goi_doi_o_moi_lan_hoi() {
    TestDatabase::run(async |test| {
        let flip = Arc::new(Flip(Mutex::new(State { has: true, left: None })));
        let app = builder(test)
            .provide::<dyn Entitlements>(flip.clone())
            .tenant("acme")
            .user_in("acme", "boss", BOSS, &everything())
            .user_in("acme", "lan", LAN, &[])
            .build()
            .await
            .unwrap();
        app.clock().set(at(OPENING));
        let acme = app.tenant("acme").await.unwrap();
        let root = root_of(acme.id()).as_uuid();
        settle_in(&app, root, json!({})).await;
        let (_, goods) = goods_at(&app, "CHAO", 100_000, None, json!({})).await;
        let house = json!({"code": "A", "name": "Kho A", "org_id": root});
        let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
        let stock = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": goods, "quantity": 999}]});
        ok(&app, "boss", "POST", "/inventory/movements", Some(stock)).await;
        let method = json!({"org_id": root, "method": {"name": "Giao", "fee_minor": 30_000, "pickup": false}});
        let method = id(&ok(&app, "boss", "POST", "/orders/shipping-methods", Some(method)).await);
        let ship = json!({"trigger": "code", "benefit": {"kind": "shipping_percent", "percent": "50"}});
        let ship = runs_at(&app, root, ship).await;
        let code = json!({"program_id": ship, "code": "NUAPHI", "terms": {}});
        ok(&app, "boss", "POST", "/promotions/codes", Some(code)).await;
        runs_at(&app, root, json!({})).await;
        let address = json!({"province_code": "01", "commune_code": "00004", "line": "1"});
        let sums = |seen: &Value| {
            let sums = &seen["amounts"];
            (minor(sums, "discount_minor"), minor(sums, "shipping_minor"), minor(sums, "total_minor"))
        };
        let mut kept = 0;
        for has in [true, false] {
            for codes in [json!(["NUAPHI"]), json!([])] {
                for n in 0..200 {
                    let body = json!({"key": format!("{has}-{codes}-{n}").replace(['"', '[', ']'], "_"), "org_id": root, "name": "A", "phone": "0912345678",
                        "shipping_method": method, "discount_codes": codes, "address": address, "lines": [{"variant_id": goods, "quantity": 1}], "payment_method": "cod"});
                    flip.arm(has, Some(n));
                    let (status, answer) = call(&app, "boss", "POST", "/orders", Some(body)).await;
                    let over = !flip.flipped();
                    flip.arm(true, None);
                    if status.is_success() {
                        let order = id(&answer["data"]);
                        let seen = ok(&app, "boss", "GET", &format!("/orders/{order}"), None).await;
                        let sums = sums(&seen);
                        let full = if codes == json!([]) { (10_000, 30_000, 120_000) } else { (10_000, 15_000, 105_000) };
                        let none = (0, 30_000, 130_000);
                        assert!(sums == full || (sums == none && codes == json!([])), "has={has} n={n} {codes}: {sums:?}");
                        // Huỷ lúc gói lại đổi giữa chừng.
                        flip.arm(true, Some(n));
                        if n % 2 == 0 {
                            let cancel = Some(json!({"reason": "other"}));
                            ok(&app, "boss", "POST", &format!("/orders/{order}/cancel"), cancel).await;
                            drain(&app).await;
                        } else if sums == full {
                            kept += 1;
                        }
                        flip.arm(true, None);
                    } else {
                        // Gõ mã mà không còn module nào nhận mã: nói ra, không lặng lẽ bỏ.
                        let code = (status.as_u16(), &answer["code"]);
                        assert_eq!(code, (409, &json!("orders.no_discount_codes")), "{answer}");
                    }
                    if over {
                        break;
                    }
                    assert!(n < 150, "không bao giờ hết lần hỏi");
                }
            }
        }
        flip.arm(true, None);
        pass(&app, Duration::from_hours(25)).await;
        audit_tenant(&acme).await;
        let read = acme.db().read_latest();
        let live = read.find::<UsedOrder>().filter(UsedOrder::STATUS.ne(use_status::RELEASED.to_owned())).count().await.unwrap();
        assert_eq!(i64::try_from(kept).unwrap(), i64::try_from(live).unwrap(), "lượt mã kẹt hay thiếu");

        // Người mua: xem rồi đặt đúng tổng đã thấy, gói đổi ở mọi chỗ giữa lúc đó.
        for has in [true, false] {
            for n in 0..200 {
                flip.arm(has, None);
                let line = json!({"variant_id": goods, "quantity": 1});
                let cart = ok(&app, "lan", "POST", "/orders/cart/view", Some(json!({}))).await;
                if cart["lines"].as_array().is_none_or(Vec::is_empty) {
                    ok(&app, "lan", "POST", "/orders/cart/lines", Some(line)).await;
                }
                let quote = json!({"shipping_method": method, "address": address});
                flip.arm(has, Some(n));
                let quote = ok(&app, "lan", "POST", "/orders/checkout/quote", Some(quote)).await;
                let total = minor(&quote, "total_minor");
                assert!([120_000, 130_000].contains(&total), "{total}");
                let order = json!({"checkout_key": format!("lan-{has}-{n}"), "expected_total_minor": total, "name": "Lan", "phone": "0912345678",
                    "address": address, "shipping_method": method, "payment_method": "cod"});
                let (status, answer) = call(&app, "lan", "POST", "/orders/checkout", Some(order)).await;
                let over = !flip.flipped();
                if status.is_success() {
                    assert_eq!(minor(&answer["data"]["order"]["amounts"], "total_minor"), total, "has={has} n={n}");
                } else {
                    assert_eq!(answer["code"], "orders.total_changed", "{answer}");
                }
                if over {
                    break;
                }
            }
        }
        flip.arm(true, None);
        pass(&app, Duration::from_hours(25)).await;
        audit_tenant(&acme).await;
    })
    .await
    .unwrap();
}
