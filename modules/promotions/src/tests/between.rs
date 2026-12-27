//! Điều gì đó đổi giữa bước tiền hàng và bước phí giao của MỘT đơn (đơn khác lấy lượt cuối, chương trình tạm dừng, người gõ bị khoá): đơn không được đặt với giá khác giá đã xin mà không ai được báo.
use std::sync::{Mutex, OnceLock};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_testkit::FakePlans;
use orders::api::{Guesser, ShippingQuery, ShippingRate, ShippingRates};

use super::*;

#[derive(Clone)]
enum Act {
    Lock(String),
    UseUp(Uuid),
    Spend(Uuid),
    UseUpCode(Uuid),
    Pause(Uuid),
    /// Gói của khách mất `promotions`.
    LosePlan(FakePlans),
}

#[derive(Default)]
struct Between {
    service: OnceLock<Arc<PromotionService>>,
    act: Mutex<Option<Act>>,
}

#[autoxide_kernel::async_trait]
impl ShippingRates for Between {
    async fn rates(
        &self,
        tenant: &TenantContext,
        _: ShippingQuery<'_>,
    ) -> Result<Vec<ShippingRate>, Error> {
        let act = self.act.lock().unwrap().take();
        if let Some(act) = act {
            if let Act::LosePlan(plans) = &act {
                let others = ["content", "catalog", "customers", "inventory", "orders", "rates"];
                plans.set_modules(tenant.id(), &others);
            } else if let Act::Lock(key) = &act {
                let wrong: Vec<String> = (0..21).map(|n| format!("KHAC{n}")).collect();
                self.service
                    .get()
                    .unwrap()
                    .guesses
                    .judge(tenant, Guesser::one(key), &wrong)
                    .await?;
            } else {
                let write = tenant.db().begin_write().await?;
                match act {
                    Act::UseUp(id) => write
                        .update::<Program>()
                        .set(Program::USED_COUNT, 5)
                        .filter(Program::ID.eq(id))
                        .exec()
                        .await
                        .map(drop)?,
                    Act::Spend(id) => write
                        .update::<Program>()
                        .set(Program::USED_MINOR, 1_000_000)
                        .filter(Program::ID.eq(id))
                        .exec()
                        .await
                        .map(drop)?,
                    Act::UseUpCode(id) => write
                        .update::<Code>()
                        .set(Code::USED_COUNT, 5)
                        .filter(Code::ID.eq(id))
                        .exec()
                        .await
                        .map(drop)?,
                    Act::Pause(id) => write
                        .update::<Program>()
                        .set(Program::STATUS, "paused".to_owned())
                        .filter(Program::ID.eq(id))
                        .exec()
                        .await
                        .map(drop)?,
                    Act::Lock(_) | Act::LosePlan(_) => {}
                }
                write.commit().await?;
            }
        }
        Ok(vec![ShippingRate::new("fast", "Fast", 30_000)])
    }
}

struct Rates(Arc<Between>);

impl Module for Rates {
    fn manifest(&self) -> Manifest {
        Manifest::new("rates", "Delivery fees for a test.").depends_on(["orders"])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn ShippingRates>(self.0.clone())
    }
}

async fn run(which: &str) {
    TestDatabase::run(async |test| {
        let between = Arc::new(Between::default());
        let app = people(builder(test)).module(Rates(between.clone())).build().await.unwrap();
        let store = stock_up(app).await;
        let _ = between.service.set(service(&store));
        let pan = store.goods("CHAO", 100_000).await;
        let ship = json!({"max_uses": 5, "budget_minor": 1_000_000, "benefit": {"kind": "shipping_percent", "percent": "50"}});
        let (program, code) = store.runs_with_code("GOODSHIP", ship, json!({"max_uses": 5})).await;
        store.runs_with_code("GOOD", json!({}), json!({})).await;
        let boss = format!("codes:user:{}", Uuid::from_u128(BOSS));
        let (codes, act) = match which {
            "lock_goods" => (json!(["GOOD"]), Act::Lock(boss)),
            "use_up" => (json!(["GOODSHIP"]), Act::UseUp(uuid(&program))),
            "spend" => (json!(["GOODSHIP"]), Act::Spend(uuid(&program))),
            "use_up_code" => (json!(["GOODSHIP"]), Act::UseUpCode(uuid(&code))),
            _ => (json!(["GOODSHIP"]), Act::Pause(uuid(&program))),
        };
        let sells = async |key: &str| {
            let body = json!({"key": key, "org_id": root(&store).as_uuid(), "name": "A", "phone": "0912345678", "shipping_method": "fast",
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}],
                "payment_method": "cod", "discount_codes": codes});
            let (status, answer) = call(&store, "boss", "POST", "/orders", Some(body)).await;
            let total = match status.is_success() {
                true => store.seen(&answer["data"]).await["amounts"]["total_minor"].clone(),
                false => Value::Null,
            };
            (status.as_u16(), total, answer["code"].clone())
        };
        let usual = sells("one").await;
        assert!(usual.0 < 300, "{usual:?}");
        *between.act.lock().unwrap() = Some(act);
        let after = sells("two").await;
        assert!(after.0 >= 400, "{which}: the order is placed without the discount asked for, and nobody is told: {usual:?} {after:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lock_goods() {
    run("lock_goods").await;
}
#[tokio::test]
async fn paused() {
    run("pause").await;
}
#[tokio::test]
async fn used_up() {
    run("use_up").await;
}
#[tokio::test]
async fn spent() {
    run("spend").await;
}
#[tokio::test]
async fn code_used_up() {
    run("use_up_code").await;
}

/// Gói của khách mất `promotions` đúng lúc đang tính phí giao của một đơn nhân viên nhập, lệnh không nêu tổng tiền: đơn được đủ các khoản giảm như lúc bắt đầu tính (cả mã của phí giao), có tính lượt;
/// không phải một nửa số khoản mà không ai được báo. Đơn sau đó mua như cửa hàng không có module.
#[tokio::test]
async fn goi_mat_giua_hai_buoc() {
    TestDatabase::run(async |test| {
        let (between, plans) = (Arc::new(Between::default()), FakePlans::default());
        let app = builder(test)
            .module(Rates(between.clone()))
            .plans(&plans)
            .tenant("acme")
            .user_in("acme", "boss", BOSS, &everything())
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
        let stock = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": goods, "quantity": 9}]});
        ok(&app, "boss", "POST", "/inventory/movements", Some(stock)).await;
        let ship = json!({"trigger": "code", "benefit": {"kind": "shipping_percent", "percent": "50"}});
        let ship = runs_at(&app, root, ship).await;
        let code = json!({"program_id": ship, "code": "NUAPHI", "terms": {}});
        ok(&app, "boss", "POST", "/promotions/codes", Some(code)).await;
        let goods_off = runs_at(&app, root, json!({})).await;
        let body = |key: &str, codes: Value| {
            json!({"key": key, "org_id": root, "name": "A", "phone": "0912345678", "shipping_method": "fast", "discount_codes": codes,
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": goods, "quantity": 1}],
                "payment_method": "cod"})
        };
        let sums = async |order: &Value| {
            let seen = ok(&app, "boss", "GET", &format!("/orders/{}", id(order)), None).await;
            let sums = &seen["amounts"];
            (minor(sums, "discount_minor"), minor(sums, "shipping_minor"), minor(sums, "total_minor"))
        };
        let usual = ok(&app, "boss", "POST", "/orders", Some(body("1", json!(["NUAPHI"])))).await;
        let usual = sums(&usual).await;
        assert_eq!(usual, (10_000, 15_000, 105_000));

        *between.act.lock().unwrap() = Some(Act::LosePlan(plans.clone()));
        let caught = ok(&app, "boss", "POST", "/orders", Some(body("2", json!(["NUAPHI"])))).await;
        assert_eq!(sums(&caught).await, usual, "đơn thành với một phần khoản giảm");
        let (status, answer) = call(&app, "boss", "POST", "/orders", Some(body("3", json!(["NUAPHI"])))).await;
        assert_eq!((status.as_u16(), &answer["code"]), (409, &json!("orders.no_discount_codes")));
        let after = ok(&app, "boss", "POST", "/orders", Some(body("4", json!([])))).await;
        assert_eq!(sums(&after).await, (0, 30_000, 130_000));

        plans.set_modules(acme.id(), &["content", "catalog", "customers", "inventory", "orders", "rates", "promotions"]);
        for program in [&ship, &goods_off] {
            let seen = ok(&app, "boss", "GET", &format!("/promotions/programs/{program}"), None).await;
            assert_eq!(minor(&seen, "used_count"), 2, "lượt của đơn thứ hai vẫn được tính");
        }
        assert_eq!(audit_tenant(&acme).await, 4);
    })
    .await
    .unwrap();
}
