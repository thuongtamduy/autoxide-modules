//! Câu trả lời cho mọi loại mã có thật mà không dùng được, so với mã không có: gõ cạnh mã khác, gõ hai kiểu, mọi cách giao, xem trước và đặt thật; và khi khoá đóng giữa hai bước.
use std::sync::{Mutex, OnceLock};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use orders::api::{Guesser, Orders, ShippingQuery, ShippingRate, ShippingRates};

use super::*;

const FAR: &str = "2027-07-31T17:00:00Z";

fn far(change: Value) -> Value {
    let mut own = json!({"ends_at": FAR});
    merge(&mut own, change);
    own
}

/// Mọi lý do mà một mã có thật là `not_usable`: cả câu trả lời, số câu hỏi database và số lần bị đếm phải như mã không có.
#[tokio::test]
async fn matrix() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let none = json!({});
        settle_in(&store, root(&store).as_uuid(), json!({"max_codes": 2})).await;
        let ship = json!({"benefit": {"kind": "shipping_percent", "percent": "50"}});
        let big = json!({"min_amount_minor": 9_000_000});
        store.runs_with_code("GOOD", far(none.clone()), none.clone()).await;
        store.runs_with_code("GOODSHIP", far(ship.clone()), none.clone()).await;
        let mut open = big.clone();
        merge(&mut open, json!({"listed": true}));
        let (listed, _) = store.runs_with_code("OPENBIG", far(open), none.clone()).await;
        ok(&store, "boss", "POST", "/promotions/codes", Some(json!({"program_id": listed, "code": "OPENPRIV", "terms": {"max_uses": 1}}))).await;
        store.runs_with_code("USEDUP", far(json!({"max_uses": 1})), none.clone()).await;
        store.runs_with_code("CODEUSED", far(none.clone()), json!({"max_uses": 1})).await;
        let mut used = ship.clone();
        merge(&mut used, json!({"max_uses": 1}));
        store.runs_with_code("SHIPUSED", far(used), none.clone()).await;
        for code in ["USEDUP", "CODEUSED", "SHIPUSED"] {
            store.guest_buys(&[(&pan, 1)], typed(&[code])).await;
        }
        store.runs_with_code("BIGMIN", far(big.clone()), none.clone()).await;
        store.runs_with_code("SIGNIN", far(json!({"max_uses_per_buyer": 1})), none.clone()).await;
        store.runs_with_code("FIRSTONE", far(json!({"first_order": true})), none.clone()).await;
        store.runs_with_code("GROUPED", far(json!({"group_ids": [Uuid::now_v7()]})), none.clone()).await;
        let mut shipbig = ship.clone();
        merge(&mut shipbig, big);
        store.runs_with_code("SHIPBIG", far(shipbig), none.clone()).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        store.quote("", Some(&cart), typed(&["WARM"])).await;
        let mut bad = Vec::new();
        for beside in [&[][..], &["GOOD"], &["GOODSHIP"], &["OPENBIG"], &["GOOD", "GOODSHIP", "OPENBIG"]] {
            for twice in [false, true] {
                for delivery in ["yes", "no", "pickup"] {
                    let mut first: Option<(String, usize, usize)> = None;
                    for code in ["MISSING", "USEDUP", "CODEUSED", "SHIPUSED", "BIGMIN", "SIGNIN", "FIRSTONE", "GROUPED", "SHIPBIG", "OPENPRIV"] {
                        store.clock().advance(Duration::from_mins(61));
                        let mut codes: Vec<String> = beside.iter().map(|one| (*one).to_owned()).collect();
                        codes.push(code.to_owned());
                        if twice {
                            codes.insert(0, code.to_lowercase());
                        }
                        let way = match delivery {
                            "yes" => json!(store.delivery),
                            "pickup" => json!(store.pickup),
                            _ => Value::Null,
                        };
                        let change = json!({"discount_codes": codes, "shipping_method": way});
                        let (quote, sql) = store.statements(store.quote("", Some(&cart), change)).await;
                        // Core nạp lại cài đặt của khách theo đồng hồ thật, trúng lệnh nào thì trúng.
                        let sql: Vec<_> = sql.iter().filter(|one| !one.contains("kernel_tenant_settings")).collect();
                        let answer = quote.to_string().replace(code, "X").replace(&code.to_lowercase(), "x");
                        let hits = sql.iter().filter(|one| one.contains("promotions_throttle")).count();
                        let seen = (answer, sql.len(), hits);
                        match &first {
                            None => first = Some(seen),
                            Some(first) if *first != seen => bad.push(format!(
                                "{beside:?} twice={twice} delivery={delivery} {code}: statements {} / {}, hits {} / {}, refused {} / {}",
                                seen.1, first.1, seen.2, first.2, quote["refused_codes"],
                                serde_json::from_str::<Value>(&first.0).unwrap()["refused_codes"],
                            )),
                            Some(_) => {}
                        }
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    })
    .await
    .unwrap();
}

/// Như trên, lúc đặt đơn.
#[tokio::test]
async fn checkout() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let none = json!({});
        let ship = json!({"benefit": {"kind": "shipping_percent", "percent": "50"}});
        let big = json!({"min_amount_minor": 9_000_000});
        store.runs(far(json!({"exclusive": true, "benefit": {"kind": "percent", "percent": "30"}}))).await;
        store.runs_with_code("LOSER", far(none.clone()), none.clone()).await;
        store.runs_with_code("GOODSHIP", far(ship.clone()), none.clone()).await;
        let mut open = big.clone();
        merge(&mut open, json!({"listed": true}));
        let (listed, _) = store.runs_with_code("OPENBIG", far(open), none.clone()).await;
        ok(&store, "boss", "POST", "/promotions/codes", Some(json!({"program_id": listed, "code": "OPENPRIV", "terms": {"max_uses": 1}}))).await;
        store.runs_with_code("BIGMIN", far(big.clone()), none.clone()).await;
        store.runs_with_code("SIGNIN", far(json!({"max_uses_per_buyer": 1})), none.clone()).await;
        let mut poor = ship.clone();
        merge(&mut poor, json!({"budget_minor": 10_000}));
        store.runs_with_code("SHIPPOOR", far(poor), none.clone()).await;
        let mut shipbig = ship.clone();
        merge(&mut shipbig, big);
        store.runs_with_code("SHIPBIG", far(shipbig), none.clone()).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let mut bad = Vec::new();
        for beside in [&[][..], &["LOSER"], &["GOODSHIP"], &["OPENBIG"], &["LOSER", "GOODSHIP"]] {
            let mut first: Option<(u16, String)> = None;
            for code in ["MISSING", "BIGMIN", "SIGNIN", "SHIPPOOR", "SHIPBIG", "OPENPRIV"] {
                // Giới hạn đã ghi: mã phí giao còn ít ngân sách chỉ xét được khi đã biết phí.
                if code == "SHIPPOOR" && beside.contains(&"LOSER") {
                    continue;
                }
                for staff in [false, true] {
                    store.clock().advance(Duration::from_mins(61));
                    let mut codes: Vec<&str> = beside.to_vec();
                    codes.push(code);
                    let key = format!("k{}", Uuid::now_v7());
                    let (status, answer) = if staff {
                        let body = json!({"key": key, "org_id": root(&store).as_uuid(), "name": "A", "phone": "0912345678", "shipping_method": store.delivery,
                            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}],
                            "payment_method": "cod", "discount_codes": codes});
                        call(&store, "boss", "POST", "/orders", Some(body)).await
                    } else {
                        let mut order = store.order(&key, 1);
                        merge(&mut order, json!({"cart_key": cart, "discount_codes": codes}));
                        call(&store, "", "POST", "/orders/checkout", Some(order)).await
                    };
                    let seen = (status.as_u16(), text(&answer["code"]));
                    match &first {
                        None => first = Some(seen),
                        Some(first) if *first != seen => bad.push(format!("{beside:?} {code} staff={staff}: {seen:?} / {first:?}")),
                        Some(_) => {}
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    })
    .await
    .unwrap();
}

/// Mã sai thứ hai mươi mốt chỉ bị từ chối ở bước phí giao: mã nào không được mở nữa đều được nêu ra, không lặng lẽ mất.
#[tokio::test]
async fn lock_in_the_delivery_step() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let ship = json!({"benefit": {"kind": "shipping_percent", "percent": "50"}});
        store.runs_with_code("GOOD", json!({}), json!({})).await;
        store.runs_with_code("GOODSHIP", ship.clone(), json!({})).await;
        let mut poor = ship;
        merge(&mut poor, json!({"budget_minor": 10_000}));
        store.runs_with_code("SHIPPOOR", poor, json!({})).await;
        store.fills("lan", &[(&pan, 1)]).await;
        store.fills("minh", &[(&pan, 1)]).await;
        for (who, last) in [("lan", "MISSING"), ("minh", "SHIPPOOR")] {
            for part in 0..2 {
                let wrong: Vec<String> = (0..10).map(|n| format!("SAI{part}X{n}")).collect();
                store.quote(who, None, json!({"discount_codes": wrong})).await;
            }
            let quote = store.quote(who, None, typed(&["GOOD", "GOODSHIP", last])).await;
            let of = |list: &str| -> Vec<String> {
                quote[list].as_array().unwrap().iter().map(|one| text(&one["code"])).collect()
            };
            let (refused, applied) = (of("refused_codes"), of("discounts"));
            assert_eq!(refused.len() + applied.len(), 3, "{quote}");
            assert!(refused.iter().any(|one| one == "GOODSHIP"), "{quote}");
        }
    })
    .await
    .unwrap();
}

/// Tính phí, và trong lúc đó làm một người khác cùng khoá đếm bị khoá.
#[derive(Default)]
struct Between {
    service: OnceLock<Arc<PromotionService>>,
    key: Mutex<Option<String>>,
}

#[autoxide_kernel::async_trait]
impl ShippingRates for Between {
    async fn rates(
        &self,
        tenant: &TenantContext,
        _: ShippingQuery<'_>,
    ) -> Result<Vec<ShippingRate>, Error> {
        let key = self.key.lock().unwrap().take();
        if let (Some(key), Some(service)) = (key, self.service.get()) {
            let wrong: Vec<String> = (0..21).map(|n| format!("KHAC{n}")).collect();
            service.guesses.judge(tenant, Guesser::one(&key), &wrong).await?;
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

/// Mã phí giao đúng, mà khoá đóng giữa hai bước: đơn không được đặt với giá khác giá đã xin.
#[tokio::test]
async fn locked_between_the_steps() {
    TestDatabase::run(async |test| {
        let between = Arc::new(Between::default());
        let app = people(builder(test)).module(Rates(between.clone())).build().await.unwrap();
        let store = stock_up(app).await;
        let _ = between.service.set(service(&store));
        let pan = store.goods("CHAO", 100_000).await;
        let ship = json!({"benefit": {"kind": "shipping_percent", "percent": "50"}});
        store.runs_with_code("GOODSHIP", ship, json!({})).await;
        let sells = async |key: &str| {
            let body = json!({"key": key, "org_id": root(&store).as_uuid(), "name": "A", "phone": "0912345678", "shipping_method": "fast",
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}],
                "payment_method": "cod", "discount_codes": ["GOODSHIP"]});
            let (status, answer) = call(&store, "boss", "POST", "/orders", Some(body)).await;
            let total = match status.is_success() {
                true => store.seen(&answer["data"]).await["amounts"]["total_minor"].clone(),
                false => Value::Null,
            };
            (status.as_u16(), total, answer["code"].clone())
        };
        let usual = sells("one").await;
        store.fills("lan", &[(&pan, 1)]).await;
        *between.key.lock().unwrap() = Some(format!("codes:user:{}", Uuid::from_u128(LAN)));
        let quote = store.quote("lan", None, json!({"discount_codes": ["GOODSHIP"], "shipping_method": "fast"})).await;
        *between.key.lock().unwrap() = Some(format!("codes:user:{}", Uuid::from_u128(BOSS)));
        let locked = sells("two").await;
        assert!(locked.0 >= 400 || locked == usual, "an order without the discount asked for, and nobody is told: {usual:?} {locked:?}");
        assert!(quote["refused_codes"].as_array().unwrap().len() == 1, "{quote}");
    })
    .await
    .unwrap();
}
