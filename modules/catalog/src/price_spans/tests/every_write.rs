//! Bất biến của bảng: với mọi nơi bán, mọi biến thể, mọi lúc từ bây giờ trở đi, dòng chứa lúc đó mang ĐÚNG giá mà hàm tính giá của website
//! (`prices_at`) trả. [`exact`] kiểm điều đó trên cả database của một khách; gọi nó sau mỗi loại lệnh làm giá đổi.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::{OrgTree, TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use self::kit::{down, up};
use crate::entity::{Price, Product, Variant};
use crate::price_plans::entity::PricePlan;
use crate::price_plans::resolve::{Listed, Place, prices_at};
use crate::price_plans::tests::{World, at};
use crate::price_spans::{self, PriceSpan};
use crate::scope;
use crate::tests::{ALL, Tree, id, ok, ok_as, on_sale, send, simple};
use crate::transfers::tests::import;

/// Chỗ test dùng phần thử nghiệm của core: khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestApp;

    fn migrator() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new("catalog", crate::migration::all())]).unwrap()
    }

    /// Lùi tới ngay trước migration `name`.
    pub(super) async fn down(app: &TestApp, name: &str) {
        let all = crate::migration::all();
        let at = all.iter().position(|one| one.name() == name).unwrap();
        let steps = u32::try_from(all.len() - at).unwrap();
        migrator().down(app.database(), "catalog", steps).await.unwrap();
    }

    pub(super) async fn up(app: &TestApp) {
        migrator().up(app.database()).await.unwrap();
    }
}

type Row = (Uuid, bool, Uuid, String, Timestamp, Timestamp, i64);

/// Mọi dòng của khách, không kể ID.
async fn rows(tenant: &TenantContext) -> BTreeSet<(Uuid, bool, Row)> {
    let rows = tenant.db().read_latest().find::<PriceSpan>().all().await.unwrap();
    let count = rows.len();
    let rows: BTreeSet<_> = rows
        .into_iter()
        .map(|row| {
            let (from, to) = (row.starts_at, row.ends_at);
            let row_of = (row.variant_id, row.whole, row.org_id, row.currency, from, to);
            let (variant, whole, org, currency, from, to) = row_of;
            let key = (variant, whole, org, currency, from, to, row.amount_minor);
            (row.product_id, row.at_home, key)
        })
        .collect();
    assert_eq!(rows.len(), count, "hai dòng giống hệt nhau");
    rows
}

/// Bảng giá theo khoảng giờ của khách khớp hàm tính giá ở mọi nơi bán, hai loại tiền, từ bây giờ tới sau mốc giờ cuối. `step`: vừa làm gì.
pub(crate) async fn exact(tenant: &TenantContext, step: &str) {
    let now = Timestamp::now();
    let read = tenant.db().read_latest();
    let products = read.find::<Product>().filter(Product::STATUS.eq("active".to_owned()));
    let products: BTreeMap<Uuid, Product> =
        products.all().await.unwrap().into_iter().map(|one| (one.id, one)).collect();
    let variants = read.find::<Variant>().filter(Variant::ACTIVE.eq(true)).all().await.unwrap();
    let variants: BTreeMap<Uuid, Uuid> = variants
        .into_iter()
        .filter(|one| products.contains_key(&one.product_id))
        .map(|one| (one.id, one.product_id))
        .collect();
    let mut prices = read.find::<Price>().all().await.unwrap();
    prices.retain(|price| variants.contains_key(&price.variant_id));
    let spans = read.find::<PriceSpan>().all().await.unwrap();
    for span in &spans {
        let product = products.get(&span.product_id);
        let product = product.unwrap_or_else(|| panic!("{step}: dòng của hàng không bán {span:?}"));
        assert_eq!(span.at_home, span.org_id == product.org_id, "{step}: {span:?}");
    }
    // Mỗi mốc: ngay trước, đúng lúc.
    let tick = Duration::from_micros(1);
    let plans = read.find::<PricePlan>().all().await.unwrap();
    let edges = plans.iter().flat_map(|plan| [Some(plan.starts_at), plan.ends_at]).flatten();
    let moments: BTreeSet<Timestamp> =
        edges.flat_map(|edge| [edge - tick, edge]).filter(|at| *at > now).chain([now]).collect();
    let units = OrgTree::units_page(tenant, &PageRequest::first(200, Order::Asc)).await.unwrap();
    let mut places = vec![Place::OwnUnits];
    for unit in units.data {
        places.push(Place::Unit(scope::chain(&read, tenant, unit.as_uuid()).await.unwrap()));
    }
    for (place, code, at) in places.iter().flat_map(|place| {
        let moments = moments.iter().map(move |at| (place, *at));
        moments.flat_map(|(place, at)| ["VND", "USD"].map(|code| (place, code, at)))
    }) {
        let context = format!("{step}: {place:?} {code} lúc {at}");
        let listed: Vec<Listed<'_>> = prices
            .iter()
            .map(|price| Listed {
                product_org: products[&variants[&price.variant_id]].org_id,
                tax_category: None,
                price,
            })
            .collect();
        let currency = Currency::parse(code).unwrap();
        let shown = prices_at(&read, place, currency, None, &listed, at).await.unwrap();
        for product in products.values() {
            let own = |span: &&PriceSpan| span.product_id == product.id;
            // Nút gần nhất có dòng của hàng này, như `Shown`.
            let unit = match place {
                Place::OwnUnits => Some(product.org_id),
                Place::Unit(chain) if chain.contains(&product.org_id) => {
                    let has =
                        |unit: &&Uuid| spans.iter().filter(own).any(|one| one.org_id == **unit);
                    chain.iter().find(has).copied()
                }
                Place::Unit(_) => None,
            };
            let live = spans.iter().filter(own).filter(|span| {
                Some(span.org_id) == unit
                    && span.currency == code
                    && span.starts_at <= at
                    && at < span.ends_at
            });
            let live = |whole: bool| -> Vec<(Uuid, i64)> {
                let live = live.clone().filter(|span| span.whole == whole);
                let mut live: Vec<_> = live.map(|one| (one.variant_id, one.amount_minor)).collect();
                live.sort_unstable();
                live
            };
            let of_product = variants.iter().filter(|(_, of)| **of == product.id);
            let expected: Vec<(Uuid, i64)> = of_product
                .filter_map(|(id, _)| Some((*id, shown.of(*id)?.offer.amount_minor)))
                .collect();
            assert_eq!(live(false), expected, "{context}: biến thể của {}", product.id);
            let whole = if product.kind == "bundle" {
                expected
            } else {
                let least = expected.iter().map(|(_, amount)| *amount).min();
                least.map(|amount| (Uuid::nil(), amount)).into_iter().collect()
            };
            assert_eq!(live(true), whole, "{context}: cả sản phẩm {}", product.id);
        }
    }
}

fn shirt(name: &str, prices: [i64; 2]) -> Value {
    let size = |code: &str| json!({"code": code, "names": {"vi": code}});
    let variant = |code: &str, amount: i64| json!({"sku": format!("{name}-{code}"), "options": {"co": code}, "price": {"amount_minor": amount}});
    json!({
        "kind": "physical",
        "translations": [{"locale": "vi", "name": name}],
        "options": [{"code": "co", "names": {"vi": "Cỡ"}, "values": [size("s"), size("m"), size("l")]}],
        "variants": [variant("s", prices[0]), variant("m", prices[1])],
    })
}

/// Hai áo và một combo đang bán, với đủ kiểu giá đặt riêng: đang chạy, tạm thời, đã hẹn, ở nút gốc, chi nhánh, cửa hàng. Kiểm sau từng lệnh.
async fn furnished(world: &World) -> [Value; 3] {
    let (app, tree) = (&world.app, &world.tree);
    let tenant = app.default_tenant();
    let one = on_sale(app, "ada", shirt("AO", [100, 200])).await;
    let mut two = shirt("QUAN", [300, 150]);
    two["org_id"] = json!(tree.a.as_uuid());
    let two = on_sale(app, "ada", two).await;
    let mut set = simple("Bộ", "BO");
    set["kind"] = json!("bundle");
    let set = ok(app, "POST", "/products", Some(set)).await;
    let slot = format!("/products/{}/variants/{}/components", id(&set), id(&set["variants"][0]));
    let parts = json!({"components": [{"variant_id": one["variants"][0]["id"]}]});
    ok(app, "PUT", &slot, Some(parts)).await;
    ok(app, "POST", &format!("/products/{}/put-on-sale", id(&set)), None).await;
    exact(&tenant, "mở bán").await;
    let item = |of: &Value, at: usize, amount: i64| json!({"variant_id": of["variants"][at]["id"], "amount_minor": amount});
    for (step, change) in [
        (
            "giá gốc hẹn giờ",
            json!({"items": [item(&one, 0, 90), item(&one, 1, 95)], "starts_at": at(10, 0)}),
        ),
        ("giá tạm ở gốc", json!({"items": [item(&one, 1, 40)], "ends_at": at(9, 0)})),
        (
            "giá lâu dài ở A",
            json!({"org_id": tree.a.as_uuid(), "items": [item(&one, 0, 500), item(&two, 0, 50)]}),
        ),
        (
            "giá tạm hẹn giờ ở A1",
            json!({"org_id": tree.a1.as_uuid(), "items": [item(&one, 0, 30), item(&two, 1, 20)], "starts_at": at(9, 30), "ends_at": at(11, 0)}),
        ),
        (
            "giá ở B",
            json!({"org_id": tree.b.as_uuid(), "items": [item(&one, 1, 10), item(&set, 0, 7)], "starts_at": at(12, 0)}),
        ),
        (
            "giá mới thay giá cũ ở A",
            json!({"org_id": tree.a.as_uuid(), "items": [item(&one, 0, 450)], "starts_at": at(10, 30)}),
        ),
    ] {
        world.change(change).await;
        exact(&tenant, step).await;
    }
    [one, two, set]
}

/// Mọi loại lệnh làm giá, biến thể hay tình trạng bán đổi. Đường ghi mới thì thêm vào đây.
#[tokio::test]
async fn khop_ham_tinh_gia_sau_moi_lenh() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let tenant = app.default_tenant();
        let [one, two, set] = furnished(&world).await;
        let list = ok(app, "POST", "/price-lists", Some(json!({"name": "Sỉ"}))).await;
        let member = json!({"variant_id": one["variants"][0]["id"], "amount_minor": 1});
        world.change(json!({"price_list_id": list["id"], "items": [member]})).await;
        exact(&tenant, "giá của bảng giá không phải của mọi người").await;
        let uri = |of: &Value, more: &str| format!("/products/{}{more}", id(of));
        let of = |at: usize, more: &str| {
            uri(&one, &format!("/variants/{}{more}", id(&one["variants"][at])))
        };
        // Hàng đã từng bán thì không xoá được: chỉ bản nháp vào thùng rác.
        let draft = ok(app, "POST", "/products", Some(simple("Nháp", "NHAP"))).await;
        let steps = [
            ("đổi giá niêm yết", "PUT", of(0, "/price"), Some(json!({"amount_minor": 120}))),
            (
                "thêm tiền tệ",
                "PUT",
                of(1, "/price"),
                Some(json!({"currency": "USD", "amount_minor": 3, "tax_included": false})),
            ),
            ("tắt biến thể", "PATCH", of(1, ""), Some(json!({"active": false}))),
            ("bật biến thể", "PATCH", of(1, ""), Some(json!({"active": true}))),
            ("bỏ một tiền tệ", "DELETE", of(1, "/price?currency=USD"), None),
            (
                "thêm biến thể",
                "POST",
                uri(&one, "/variants"),
                Some(json!({"sku": "AO-l", "options": {"co": "l"}, "price": {"amount_minor": 5}})),
            ),
            ("ngừng bán", "POST", uri(&two, "/stop-selling"), None),
            ("bán lại", "POST", uri(&two, "/put-on-sale"), None),
            ("sửa thứ khác", "PATCH", uri(&two, ""), Some(json!({"tax_category": "vat.standard"}))),
            ("ngừng combo", "POST", uri(&set, "/stop-selling"), None),
            ("xoá bản nháp", "DELETE", uri(&draft, ""), None),
            ("lấy lại bản nháp", "POST", format!("/trash{}/restore", uri(&draft, "")), None),
            ("bán bản nháp", "POST", uri(&draft, "/put-on-sale"), None),
            ("combo bán lại", "POST", uri(&set, "/put-on-sale"), None),
        ];
        for (step, method, uri, body) in steps {
            let (status, answer) = send(app, "ada", method, &uri, "*", body).await;
            assert!(status.is_success(), "{step}: {answer}");
            exact(&tenant, step).await;
        }
        let (_, errors) =
            import(app, "ada", "catalog.products", "sku,price\nAO-m,77\nQUAN-s,88\n", false).await;
        assert_eq!(errors, []);
        exact(&tenant, "nhập file").await;
        let mut stopped = BTreeSet::new();
        // Dừng lần lượt mọi giá còn hiệu lực hay đã hẹn; giữa chừng giờ trôi, job lúc chạy lúc không.
        for (round, now) in [at(9, 0), at(9, 30), at(10, 0), at(10, 45), at(11, 0), at(12, 5)]
            .into_iter()
            .enumerate()
        {
            world.go(now);
            exact(&tenant, &format!("tới {now}, job chưa chạy")).await;
            if round % 2 == 1 {
                world.work().await;
                exact(&tenant, &format!("tới {now}, job đã chạy")).await;
            }
            // Giá ở nút gốc đã thành giá niêm yết thì không dừng được (409): lấy giá của chi nhánh, đang chạy hay đã hẹn.
            for (state, unit) in [("active", world.tree.a), ("scheduled", world.tree.b)] {
                let uri = format!("/price-plans?state={state}&limit=1&org_id={}", unit.as_uuid());
                for plan in ok(app, "GET", &uri, None).await.as_array().unwrap() {
                    ok(app, "POST", "/price-plans/stop", Some(json!({"ids": [plan["id"]]}))).await;
                    exact(&tenant, &format!("dừng một giá {state} lúc {now}")).await;
                    stopped.insert(state);
                }
            }
        }
        assert_eq!(stopped.len(), 2, "đã dừng cả giá đang chạy lẫn giá đã hẹn");
    })
    .await
    .unwrap();
}

/// Database của bản trước m0019: nâng lên thì có ĐÚNG những dòng mà lệnh ghi đã tạo ra, gồm giá đặt riêng đang chạy và đã hẹn; không phải đợi
/// lần sửa nào.
#[tokio::test]
async fn du_lieu_truoc_m0019() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let tenant = app.default_tenant();
        let [_, two, _] = furnished(&world).await;
        ok(app, "POST", "/products", Some(simple("Nháp", "NHAP"))).await;
        let hat = ok(app, "POST", "/products", Some(simple("Mũ", "MU"))).await;
        ok(app, "DELETE", &format!("/products/{}", id(&hat)), None).await;
        // Giờ trôi qua vài mốc, sổ ghi một nửa: có giá `done`, `running`, `waiting`.
        world.go(at(9, 30));
        world.work().await;
        world.go(at(10, 10));
        ok(
            app,
            "PATCH",
            &format!("/products/{}", id(&two)),
            Some(json!({"tax_category": "vat.standard"})),
        )
        .await;
        down(app, "m0019_sort_and_search").await;
        up(app).await;
        exact(&tenant, "vừa nâng cấp").await;
        let filled = rows(&tenant).await;
        let write = tenant.db().begin_write().await.unwrap();
        let ids = write.find::<Product>().select((Product::ID,)).all().await.unwrap();
        let ids: Vec<Uuid> = ids.into_iter().map(|(id,)| id).collect();
        price_spans::sync(&write, &tenant, &ids, Timestamp::now()).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(rows(&tenant).await, filled, "tính lại không đổi dòng nào");
        assert!(filled.iter().any(|(_, at_home, _)| !at_home), "có dòng của giá chi nhánh");
        world.go(at(12, 5));
        exact(&tenant, "nhiều giờ sau, không lệnh nào").await;
    })
    .await
    .unwrap();
}

/// Tách khách giữ nguyên ID nút, nên hai khách trong một database có thể cùng có một nút, nằm dưới hai nút khác nhau. Bước dữ liệu không được lấy cây
/// của khách này tính giá cho khách kia.
#[tokio::test]
async fn hai_khach_chung_id_nut_truoc_m0019() {
    TestDatabase::run(async |test| {
        test.clock().set(at(8, 0));
        let app = TestApp::builder(test)
            .tenant("acme")
            .tenant("beta")
            .user_in("acme", "ada", 0xada, &ALL)
            .user_in("beta", "eve", 0xe7e, &ALL)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned(root_of(acme.id()));
        // Ở acme: A → A1. Ở beta: B → A1.
        let other = Tree { root: tree.root, a: tree.b, b: tree.a, a1: tree.a1 };
        let (a, b, a1) = (tree.a, tree.b, tree.a1);
        tree.plant(&app, Some("acme")).await;
        other.plant(&app, Some("beta")).await;
        for (who, above) in [("ada", a), ("eve", b)] {
            let mut body = simple("Áo", "AO");
            body["org_id"] = json!(above.as_uuid());
            let made = on_sale(&app, who, body).await;
            let item = json!({"variant_id": made["variants"][0]["id"], "amount_minor": 70});
            let change = json!({"org_id": a1.as_uuid(), "items": [item]});
            ok_as(&app, who, "POST", "/price-changes", Some(change)).await;
        }
        down(&app, "m0019_sort_and_search").await;
        up(&app).await;
        for slug in ["acme", "beta"] {
            let tenant = app.tenant(slug).await.unwrap();
            exact(&tenant, slug).await;
            let own = rows(&tenant).await;
            assert!(own.iter().any(|(_, at_home, _)| !at_home), "{slug}: {own:?}");
        }
    })
    .await
    .unwrap();
}
