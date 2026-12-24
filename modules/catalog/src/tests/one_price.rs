//! Một giá ở mọi nơi, giá gạch, sổ lịch sử giá.

use std::collections::BTreeMap;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::tenancy::OrgId;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;
use serde_json::{Value, json};

use crate::api::{Catalog, PriceQuery};
use crate::price_plans::tests::{World, at, variant};
use crate::restrictions::tests::{complaint, lift, restrict};
use crate::tests::{id, ok, on_sale, public, send, simple};
use crate::transfers::tests::import;

const TICK: Duration = Duration::from_micros(1);

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(sides).unwrap()).unwrap()
    }
}

fn sized(name: &str, sku: &str, prices: [i64; 2]) -> Value {
    let size = |code: &str| json!({"code": code, "names": {"vi": code}});
    let variant = |code: &str, amount: i64| json!({"sku": format!("{sku}-{code}"), "options": {"co": code}, "price": {"amount_minor": amount}});
    json!({
        "kind": "physical",
        "translations": [{"locale": "vi", "name": name}],
        "options": [{"code": "co", "names": {"vi": "Cỡ"}, "values": [size("s"), size("m")]}],
        "variants": [variant("s", prices[0]), variant("m", prices[1])],
    })
}

fn slug(product: &Value) -> &str {
    product["translations"][0]["slug"].as_str().unwrap()
}

/// `(giá, giá gạch)` của một `PriceResponse`.
fn money(price: &Value) -> (i64, Option<i64>) {
    (price["amount_minor"].as_i64().unwrap(), price["compare_at_minor"].as_i64())
}

type Seen = BTreeMap<String, (i64, Option<i64>)>;

/// Giá từng biến thể của `product` ở trang của nó.
async fn on_page(world: &World, product: &Value, site: &str) -> Seen {
    let (status, page) =
        public(&world.app, &format!("/products/{}?locale=vi{site}", slug(product))).await;
    assert!(status.is_success(), "{page}");
    let all = page["data"]["variants"].as_array().unwrap().iter();
    all.map(|one| (id(one), money(&one["price"]))).collect()
}

fn lowest(seen: &Seen) -> i64 {
    seen.values().map(|(amount, _)| *amount).min().unwrap()
}

/// Lịch giá ngẫu nhiên: trang, danh sách (mặc định, sắp, lọc đúng bằng giá), bộ sưu tập (chọn tay, theo giá), hàng liên quan, gợi ý, `list_prices`,
/// `unit-prices` nói cùng một giá ở từng micro giây quanh mốc; cuối cùng `shown-at` nói lại đúng thứ đã hiện.
#[tokio::test]
async fn moi_nguon_cung_mot_gia() {
    for seed in [0x5eed_0b01_u64] {
        TestDatabase::run(async |test| {
            let world = World::new(test).await;
            let app = &world.app;
            let mut dice = Dice(seed);
            let mut goods = Vec::new();
            for n in 0..3 {
                goods.push(on_sale(app, "ada", sized(&format!("Hang{n}"), &format!("H{n}"), [300 + n, 400 + n])).await);
            }
            let ids: Vec<&Value> = goods.iter().map(|one| &one["id"]).collect();
            let anchor = on_sale(app, "ada", simple("Moc", "MOC")).await;
            ok(app, "PUT", &format!("/products/{}/related", id(&anchor)), Some(json!({"goes_with": ids}))).await;
            for (name, more) in [("Tay", json!({"product_ids": ids})), ("Gia", json!({"rules": {"price_to_minor": 90_000}}))] {
                let mut body = more;
                body["translations"] = json!([{"locale": "vi", "name": name}]);
                ok(app, "POST", "/collections", Some(body)).await;
            }
            let units = [("", world.tree.root), ("&site=a", world.tree.a), ("&site=a1", world.tree.a1), ("&site=b", world.tree.b)];
            let mut shown: Vec<(Timestamp, usize, OrgId, Seen)> = Vec::new();
            let mut edges: Vec<Timestamp> = Vec::new();
            let mut now = at(8, 1);
            for round in 0..5 {
                world.go(now);
                for _ in 0..4 {
                    let product = &goods[dice.roll(3)];
                    let one = &product["variants"][dice.roll(2)];
                    let amount = 1 + dice.roll(900);
                    let done = match dice.roll(6) {
                        0 => {
                            let uri = format!("/products/{}/variants/{}/price", id(product), id(one));
                            send(app, "ada", "PUT", &uri, "*", Some(json!({"amount_minor": amount}))).await
                        }
                        1 => {
                            let uri = "/price-plans?limit=50&state=active".to_owned();
                            let plans = ok(app, "GET", &uri, None).await;
                            let plans = plans.as_array().unwrap();
                            if plans.is_empty() {
                                continue;
                            }
                            let plan = &plans[dice.roll(plans.len())]["id"];
                            send(app, "ada", "POST", "/price-plans/stop", "*", Some(json!({"ids": [plan]}))).await
                        }
                        2 => {
                            let sku = one["sku"].as_str().unwrap();
                            let (_, errors) = import(app, "ada", "catalog.products", &format!("sku,price\n{sku},{amount}\n"), false).await;
                            assert_eq!(errors, []);
                            continue;
                        }
                        _ => {
                            let start = now + Duration::from_micros(i64::try_from(dice.roll(200_000_000)).unwrap() + 1);
                            let end = start + Duration::from_micros(i64::try_from(dice.roll(300_000_000)).unwrap() + 1);
                            let mut body = json!({"org_id": units[dice.roll(4)].1.as_uuid(), "items": [{"variant_id": one["id"], "amount_minor": amount}]});
                            if dice.roll(3) > 0 {
                                body["starts_at"] = json!(start);
                                edges.push(start);
                            }
                            if dice.roll(3) > 0 {
                                body["ends_at"] = json!(end);
                                edges.push(end);
                            }
                            send(app, "ada", "POST", "/price-changes", "*", Some(body)).await
                        }
                    };
                    assert!(done.0.is_success() || done.0.as_u16() == 409, "{done:?}");
                }
                if dice.roll(2) == 0 {
                    world.work().await;
                }
                edges.sort_unstable();
                edges.retain(|edge| *edge > now + TICK);
                // Ba mốc tới: ngay trước, đúng lúc, ngay sau.
                let near: Vec<Timestamp> = edges.iter().take(3).flat_map(|edge| [*edge - TICK, *edge, *edge + TICK]).collect();
                for moment in [now].into_iter().chain(near) {
                    if moment < now {
                        continue;
                    }
                    now = moment;
                    world.go(now);
                    for (site, unit) in units {
                        let context = format!("vòng {round} {now} {site}");
                        let mut least = BTreeMap::new();
                        for (index, product) in goods.iter().enumerate() {
                            let seen = on_page(&world, product, site).await;
                            // `list_prices` và `unit-prices`.
                            let own: Vec<uuid::Uuid> = seen.keys().map(|one| one.parse().unwrap()).collect();
                            let catalog = app.api::<dyn Catalog>().unwrap();
                            let query = PriceQuery::new(unit, Currency::VND, &own);
                            let listed = catalog.list_prices(&app.default_tenant(), query).await.unwrap();
                            let listed: Seen = listed.into_iter().map(|one| (one.variant_id.to_string(), (one.amount_minor, one.compare_at_minor))).collect();
                            assert_eq!(listed, seen, "list_prices {context}");
                            let uri = format!("/unit-prices?product_id={}&org_id={}", id(product), unit.as_uuid());
                            let found = ok(app, "GET", &uri, None).await;
                            let found: Seen = found["variants"].as_array().unwrap().iter().map(|one| (one["variant_id"].as_str().unwrap().to_owned(), money(one))).collect();
                            assert_eq!(found, seen, "unit-prices {context}");
                            least.insert(id(product), lowest(&seen));
                            shown.push((now, index, unit, seen));
                        }
                        let from = |body: &Value| -> BTreeMap<String, i64> {
                            let all = body.as_array().unwrap().iter();
                            let all = all.filter(|one| one["id"] != anchor["id"]);
                            all.map(|one| (id(one), one["price_from"]["amount_minor"].as_i64().unwrap())).collect()
                        };
                        for uri in [
                            format!("/products?locale=vi{site}"),
                            format!("/products?locale=vi&sort=price{site}"),
                            format!("/products?locale=vi&sort=price&order=desc{site}"),
                            format!("/products?locale=vi&price_max=90000{site}"),
                            format!("/collections/tay/products?locale=vi{site}"),
                            format!("/collections/tay/products?locale=vi&sort=price{site}"),
                            format!("/collections/gia/products?locale=vi{site}"),
                        ] {
                            let (_, body) = public(app, &uri).await;
                            assert_eq!(from(&body["data"]), least, "{uri} {context}");
                            if uri.contains("sort=price") {
                                let mut order: Vec<i64> = body["data"].as_array().unwrap().iter().map(|one| one["price_from"]["amount_minor"].as_i64().unwrap()).collect();
                                if uri.contains("desc") {
                                    order.reverse();
                                }
                                assert!(order.is_sorted(), "{uri} {context}: {order:?}");
                            }
                        }
                        let (_, near) = public(app, &format!("/products/moc/related?locale=vi{site}")).await;
                        assert_eq!(from(&near["data"]["goes_with"]), least, "liên quan {context}");
                        let (_, typed) = public(app, &format!("/product-suggestions?locale=vi&q=hang{site}")).await;
                        assert_eq!(from(&typed["data"]["products"]), least, "gợi ý {context}");
                        for (product, amount) in &least {
                            // Lọc đúng bằng giá thì có, hụt một đồng thì không.
                            let has = async |low: i64, high: i64| {
                                let uri = format!("/products?locale=vi&price_min={low}&price_max={high}{site}");
                                public(app, &uri).await.1["data"].as_array().unwrap().iter().any(|one| one["id"] == **product)
                            };
                            assert!(has(*amount, *amount).await, "lọc đúng giá {context}");
                            assert!(!has(0, *amount - 1).await, "lọc hụt một đồng {context}");
                        }
                    }
                }
                now = now + Duration::from_millis(1);
            }
            // Bản đã đăng: đúng con số đã hiện, ở từng lúc, từng nơi.
            world.go(now + Duration::from_mins(60));
            world.work().await;
            for (moment, index, unit, seen) in &shown {
                let uri = format!("/products/{}/shown-at?at={moment:?}&org_id={}", id(&goods[*index]), unit.as_uuid());
                let page = ok(app, "GET", &uri, None).await;
                let then = page["prices"].as_array().unwrap().iter();
                let then: BTreeMap<String, i64> = then.map(|one| (one["variant_id"].as_str().unwrap().to_owned(), one["price"]["amount_minor"].as_i64().unwrap())).collect();
                let seen: BTreeMap<String, i64> = seen.iter().map(|(id, (amount, _))| (id.clone(), *amount)).collect();
                assert_eq!(then, seen, "shown-at {moment} {unit:?}");
            }
        })
        .await
        .unwrap();
    }
}

/// Giờ gửi lên nhỏ hơn micro giây: hai database cắt như nhau, và mốc đúng ở micro giây đã cắt. `shown-at` ở hai đầu lịch không hỏng.
#[tokio::test]
async fn mau_giay_va_hai_dau_lich() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let pan = world.product("Chảo").await;
        let body = json!({
            "starts_at": "2030-01-01T09:00:00.123456999Z", "ends_at": "2030-01-01T17:00:00.654321999+07:00",
            "items": [{"variant_id": variant(&pan), "amount_minor": 70_000}],
        });
        world.change(body).await;
        let start = at(9, 0) + Duration::from_micros(123_456);
        let end = at(10, 0) + Duration::from_micros(654_321);
        for (now, amount) in [(start - TICK, 100_000), (start, 70_000), (end - TICK, 70_000), (end, 100_000)] {
            world.go(now);
            for site in ["", "&site=a1"] {
                assert_eq!(on_page(&world, &pan, site).await.values().next().unwrap().0, amount, "{now}");
                let (_, list) = public(app, &format!("/products?locale=vi&sort=price{site}")).await;
                assert_eq!(list["data"][0]["price_from"]["amount_minor"], amount, "{now}");
            }
        }
        for extreme in ["0001-01-01T00:00:00Z", "9999-12-31T23:59:59Z"] {
            let (status, answer) = send(app, "ada", "GET", &format!("/products/{}/shown-at?at={extreme}", id(&pan)), "*", None).await;
            assert!(!status.is_server_error(), "{extreme}: {status} {answer}");
        }
    })
    .await
    .unwrap();
}

/// Số ở hai đầu, số âm, 0 đồng, cộng trừ tràn.
#[tokio::test]
async fn so_o_hai_dau() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let pan = world.product("Chảo").await;
        let top = 999_999_999_999_999_i64;
        let change = async |item: Value, more: Value| {
            let mut body = more;
            body["items"] = json!([{"variant_id": variant(&pan)}]);
            for (key, value) in item.as_object().unwrap() {
                body["items"][0][key] = value.clone();
            }
            send(app, "ada", "POST", "/price-changes", "*", Some(body)).await.0.as_u16()
        };
        for (item, expected) in [
            (json!({"change_minor": i64::MAX}), 422),
            (json!({"change_minor": i64::MIN}), 422),
            (json!({"change_minor": -100_001}), 422),
            (json!({"amount_minor": -1}), 422),
            (json!({"amount_minor": top + 1}), 422),
            (json!({"amount_minor": top}), 200),
            (json!({"change_minor": 1}), 422),
            (json!({"change_minor": -top}), 200),
        ] {
            assert_eq!(change(item.clone(), json!({})).await, expected, "{item}");
        }
        assert_eq!(on_page(&world, &pan, "").await.values().next(), Some(&(0, None)));
        let (_, list) = public(app, "/products?locale=vi&sort=price&price_max=0").await;
        assert_eq!(list["data"][0]["price_from"]["amount_minor"], 0);
        assert_eq!(change(json!({"amount_minor": top}), json!({"ends_at": at(9, 0)})).await, 200);
        let (_, list) =
            public(app, &format!("/products?locale=vi&price_min={top}&price_max={top}")).await;
        assert_eq!(list["data"][0]["price_from"]["amount_minor"], top);
    })
    .await
    .unwrap();
}

/// Combo đang thiếu món (không ai mua được), hay hàng đang bị ẩn vì pháp lý, được nâng giá rồi mở đợt "giảm": giá gạch là số chưa người mua nào
/// trả được. DECISIONS: giá gạch là "giá người mua đã trả thật tại nút đó ngay trước khi đợt tạm thời bắt đầu", "lúc đó hàng chưa bán […] thì
/// không gạch".
#[tokio::test]
async fn gia_gach_cua_hang_dang_khong_ai_mua_duoc() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let (pot, cup) = (world.product("Nồi").await, world.product("Cốc").await);
        let mut set = simple("Bộ nồi", "BO");
        set["kind"] = json!("bundle");
        let set = ok(app, "POST", "/products", Some(set)).await;
        let slot = format!("/products/{}/variants/{}/components", id(&set), variant(&set));
        ok(app, "PUT", &slot, Some(json!({"components": [{"variant_id": variant(&pot)}]}))).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&set)), None).await;

        world.go(at(8, 10));
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&pot)), None).await;
        let hidden = restrict(app, &format!("/products/{}", id(&cup)), complaint()).await;
        world.go(at(8, 20));
        for product in [&set, &cup] {
            let price = format!("/products/{}/variants/{}/price", id(product), variant(product));
            ok(app, "PUT", &price, Some(json!({"amount_minor": 900_000}))).await;
        }
        world.go(at(8, 30));
        for product in [&set, &cup] {
            world.change(json!({"ends_at": at(12, 0), "items": [{"variant_id": variant(product), "amount_minor": 100_000}]})).await;
        }
        world.go(at(8, 40));
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&pot)), None).await;
        lift(app, &hidden).await;
        let struck = async |product: &Value| *on_page(&world, product, "").await.values().next().unwrap();
        assert_eq!(
            (struck(&set).await, struck(&cup).await),
            ((100_000, None), (100_000, None)),
            "(combo thiếu món, hàng bị ẩn): chưa ai trả được 900.000"
        );
    })
    .await
    .unwrap();
}

/// `shown-at` nói "What a buyer paid there then", nhưng trả cả giá của biến thể lúc đó đang TẮT: không ai mua được, trang không hiện nó.
#[tokio::test]
async fn shown_at_co_gia_cua_bien_the_dang_tat() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let made = on_sale(app, "ada", sized("Áo", "AO", [100, 200])).await;
        let off = format!("/products/{}/variants/{}", id(&made), id(&made["variants"][1]));
        world.go(at(8, 30));
        ok(app, "PATCH", &off, Some(json!({"active": false}))).await;
        world.go(at(9, 0));
        let seen = on_page(&world, &made, "").await;
        let page =
            ok(app, "GET", &format!("/products/{}/shown-at?at={:?}", id(&made), at(9, 0)), None)
                .await;
        let then: Vec<&str> = page["prices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one["variant_id"].as_str().unwrap())
            .collect();
        assert_eq!(then, seen.keys().map(String::as_str).collect::<Vec<_>>(), "{page}");
    })
    .await
    .unwrap();
}

/// Đợt giảm hẹn trước bắt đầu lúc hàng đang bị ẩn / combo đang thiếu món; hết ẩn, có lại món TRƯỚC khi job ghi sổ chạy. Lúc đợt bắt đầu chưa ai
/// mua được nên không được gạch.
#[tokio::test]
async fn dot_giam_bat_dau_luc_chua_ban_ma_job_tre() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let cup = world.product("Coc").await;
        let pot = world.product("Noi").await;
        let mut set = simple("Bo", "BO");
        set["kind"] = json!("bundle");
        let set = ok(app, "POST", "/products", Some(set)).await;
        let slot = format!("/products/{}/variants/{}/components", id(&set), variant(&set));
        ok(app, "PUT", &slot, Some(json!({"components": [{"variant_id": variant(&pot)}]}))).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&set)), None).await;
        world.go(at(8, 10));
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&pot)), None).await;
        let hidden = restrict(app, &format!("/products/{}", id(&cup)), complaint()).await;
        world.go(at(8, 20));
        // Giá cao đặt trong lúc không ai mua được, rồi hẹn đợt "giảm".
        for product in [&set, &cup] {
            let price = format!("/products/{}/variants/{}/price", id(product), variant(product));
            ok(app, "PUT", &price, Some(json!({"amount_minor": 900_000}))).await;
            world.change(json!({"starts_at": at(8, 30), "ends_at": at(12, 0), "items": [{"variant_id": variant(product), "amount_minor": 100_000}]})).await;
        }
        // 08:30 đợt bắt đầu, job chưa chạy. 08:31 hàng trở lại.
        world.go(at(8, 31));
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&pot)), None).await;
        lift(app, &hidden).await;
        world.work().await;
        let struck = async |slug: &str| {
            let (_, page) = public(app, &format!("/products/{slug}?locale=vi")).await;
            page["data"]["variants"][0]["price"]["compare_at_minor"].clone()
        };
        assert_eq!((struck("bo").await, struck("coc").await), (Value::Null, Value::Null), "(combo, hàng bị ẩn): chưa ai trả được 900.000");
    })
    .await
    .unwrap();
}
