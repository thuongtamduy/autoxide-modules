//! Điều gì đó đổi giữa bước tiền hàng và bước phí giao của MỘT đơn (đơn khác lấy lượt cuối, chương trình tạm dừng, người gõ bị khoá): đơn không được đặt với giá khác giá đã xin mà không ai được báo.
use std::sync::{Mutex, OnceLock};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use orders::api::{Guesser, Orders, ShippingQuery, ShippingRate, ShippingRates};

use super::*;

#[derive(Clone)]
enum Act {
    Lock(String),
    UseUp(Uuid),
    Spend(Uuid),
    UseUpCode(Uuid),
    Pause(Uuid),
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
            if let Act::Lock(key) = &act {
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
                    Act::Lock(_) => {}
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
        context.require::<dyn Orders>()?.plug_shipping(self.0.clone())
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
