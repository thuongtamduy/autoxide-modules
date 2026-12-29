//! Quà khai theo giá vốn (Thông tư 39/2025 Điều 3 khoản 3): `inventory` biết giá vốn thì lời khai được kiểm, và giá vốn không ra khỏi phép tính.
use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_testkit::FakePlans;

use super::*;

fn only(ids: &[&str]) -> Value {
    ids.iter().map(|id| json!({"kind": "variant", "id": id})).collect()
}

/// Hàng giá `price` đang có `count` cái trong kho `house`, mỗi cái nhập giá `cost` chưa thuế; trả ID biến thể.
async fn costing(app: &TestApp, house: &str, sku: &str, price: i64, cost: i64) -> String {
    costing_at(app, None, house, sku, price, cost).await
}

/// Như trên, hàng của nút `org`.
async fn costing_at(
    app: &TestApp,
    org: Option<OrgId>,
    house: &str,
    sku: &str,
    price: i64,
    cost: i64,
) -> String {
    let (_, variant) = goods_at(app, sku, price, org, json!({})).await;
    let body = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase",
        "lines": [{"variant_id": variant, "quantity": 100, "unit_cost": {"amount_minor": cost, "currency": "VND"}}]});
    ok(app, "boss", "POST", "/inventory/movements", Some(body)).await;
    variant
}

fn at_cost() -> Value {
    json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"})
}

/// Thân lệnh soạn "mua 1 `bought` tặng 1 `given`" ở nút gốc.
fn gives(bought: &str, given: &str) -> Value {
    let change = json!({"include": only(&[bought]), "gifts": only(&[given]),
        "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1}});
    json!({"program": plan(change)})
}

async fn drafts(app: &TestApp, who: &str, body: Value) -> String {
    id(&ok(app, who, "POST", "/promotions/programs", Some(body)).await)
}

async fn get_as(app: &TestApp, who: &str, uri: &str) -> Value {
    ok(app, who, "GET", uri, None).await
}

/// "Mua 1 `bought` tặng 1 `given`", khai theo giá vốn, đã bật.
async fn declares(app: &TestApp, org: Uuid, bought: &str, given: &str) -> String {
    let change = json!({"include": only(&[bought]), "gifts": only(&[given]),
        "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1}});
    let body = json!({"org_id": org, "program": plan(change)});
    let made = id(&ok(app, "boss", "POST", "/promotions/programs", Some(body)).await);
    let uri = format!("/promotions/programs/{made}");
    let legal = json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"});
    ok(app, "boss", "PUT", &format!("{uri}/legal"), Some(legal)).await;
    ok(app, "boss", "POST", &format!("{uri}/activate"), None).await;
    made
}

/// Hàng mua giá 100.000 nên hạn mức là 50.000. Quà bán 90.000, thuế 8%: nhập 46.296 thì đã trả 50.000 (làm tròn lên), vừa đúng; nhập 46.297 thì quá, nên món đó chỉ còn được GIẢM GIÁ, nhiều nhất một nửa.
#[tokio::test]
async fn gia_von_that_quyet_dinh_loi_khai_co_dung_khong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        let within = costing(&store, &store.house, "VUA", 90_000, 46_296).await;
        let beyond = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        // Kho mua hớ, còn giá đang bán thì trong hạn mức: luật cho lấy giá thị trường.
        let cheap = costing(&store, &store.house, "RE", 45_000, 80_000).await;
        for (given, off, lowered) in [
            (&within, 90_000, json!([])),
            (&beyond, 45_000, json!(["legal_cap"])),
            (&cheap, 45_000, json!([])),
        ] {
            let program = declares(&store, root(&store).as_uuid(), &a, given).await;
            let trial = store.tries(&[(&a, 1), (given, 1)], json!({})).await;
            assert_eq!(minor(&trial, "discount_minor"), off, "{trial}");
            assert_eq!(trial["steps"][0]["lowered_by"], lowered, "{trial}");
            let cart = store.guest_cart(&[(&a, 1), (given, 1)]).await;
            let quote = store.quote("", Some(&cart), json!({})).await;
            assert_eq!(minor(&quote, "discount_minor"), off, "{quote}");
            // Giá vốn, và mọi số tính từ nó, không ra tới người mua hay nhân viên khuyến mại.
            for secret in ["46296", "46297", "50001", "46.29", "50.001", "86400"] {
                let said = format!("{quote}{trial}");
                assert!(!said.contains(secret), "{secret}: {said}");
            }
            ok(
                &store,
                "boss",
                "POST",
                &format!("/promotions/programs/{program}/end"),
                Some(json!({"reason": "other"})),
            )
            .await;
        }
    })
    .await
    .unwrap();
}

/// Cửa hàng chọn chỉ cảnh báo: phần vượt nói theo giá đang bán.
#[tokio::test]
async fn chi_canh_bao_thi_noi_phan_vuot_theo_gia_ban() {
    TestDatabase::run(async |test| {
        let app = people(builder(test).setting("APP_PROMOTIONS_LIMIT_MODE", "warn"));
        let store = stock_up(app.build().await.unwrap()).await;
        let a = store.goods("A", 100_000).await;
        let beyond = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        declares(&store, root(&store).as_uuid(), &a, &beyond).await;
        let trial = store.tries(&[(&a, 1), (&beyond, 1)], json!({})).await;
        assert_eq!(minor(&trial, "discount_minor"), 90_000);
        assert_eq!(minor(&trial["steps"][0], "above_legal_limit_minor"), 40_000, "{trial}");
    })
    .await
    .unwrap();
}

/// Không ai ghi giá vốn: theo lời khai của cửa hàng.
#[tokio::test]
async fn khong_biet_gia_von_thi_theo_loi_khai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g) = (store.goods("A", 100_000).await, store.goods("G", 90_000).await);
        declares(&store, root(&store).as_uuid(), &a, &g).await;
        let trial = store.tries(&[(&a, 1), (&g, 1)], json!({})).await;
        assert_eq!(minor(&trial, "discount_minor"), 90_000, "{trial}");
        // Ghi giá vốn vào là áp ngay ở lần hỏi sau.
        let cost = json!({"warehouse_id": store.house, "currency": "VND", "lines": [{"variant_id": g, "unit_cost_minor": 60_000}]});
        ok(&store, "boss", "POST", "/inventory/costs", Some(cost)).await;
        let trial = store.tries(&[(&a, 1), (&g, 1)], json!({})).await;
        assert_eq!(minor(&trial, "discount_minor"), 45_000, "{trial}");
    })
    .await
    .unwrap();
}

/// Gói của khách không gồm `inventory`: như không có module đó. Có lại thì kiểm lại.
#[tokio::test]
async fn goi_khong_co_kho_thi_theo_loi_khai() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let app = builder(test).tenant("acme").plans(&plans);
        let app = app.user_in("acme", "boss", BOSS, &everything()).build().await.unwrap();
        let tenant = app.tenant("acme").await.unwrap();
        let org = root_of(tenant.id()).as_uuid();
        let store = stock_up_at(app, org).await;
        let a = store.goods("A", 100_000).await;
        let beyond = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        declares(&store, org, &a, &beyond).await;
        let off = async || {
            let lines =
                json!([{"variant_id": a, "quantity": 1}, {"variant_id": beyond, "quantity": 1}]);
            let body = json!({"org_id": org, "lines": lines});
            minor(
                &ok(&store, "boss", "POST", "/promotions/evaluate", Some(body)).await,
                "discount_minor",
            )
        };
        assert_eq!(off().await, 45_000);
        plans
            .set_modules(tenant.id(), &["content", "catalog", "customers", "orders", "promotions"]);
        assert_eq!(off().await, 90_000);
        plans.set_modules(
            tenant.id(),
            &["content", "catalog", "customers", "inventory", "orders", "promotions"],
        );
        assert_eq!(off().await, 45_000);
    })
    .await
    .unwrap();
}

/// Tách chi nhánh khi chương trình của nó đang chạy: khách mới vẫn kiểm bằng giá vốn trong kho đi theo; gộp về cũng vậy.
#[tokio::test]
async fn tach_gop_khach_van_kiem_gia_von() {
    TestDatabase::run(async |test| {
        let boss = || {
            let rights = everything().into_iter().map(str::to_owned);
            Principal::new(Uuid::from_u128(BOSS), rights)
        };
        let app = builder(test).tenant("acme").placement("spare");
        let app = app.principal_in("acme", "boss", boss()).publish_users().build().await.unwrap();
        app.clock().set(at(OPENING));
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        let branch = tree.a.as_uuid();
        settle_in(&app, tree.root.as_uuid(), json!({})).await;
        let body = json!({"code": "KA", "name": "Kho A", "org_id": branch});
        let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(body)).await);
        let bought = costing_at(&app, Some(tree.a), &house, "A", 100_000, 10_000).await;
        let within = costing_at(&app, Some(tree.a), &house, "VUA", 90_000, 46_296).await;
        let beyond = costing_at(&app, Some(tree.a), &house, "QUA", 90_000, 46_297).await;
        for given in [&within, &beyond] {
            declares(&app, branch, &bought, given).await;
        }
        let off = async |who: &str, given: &str| {
            let lines = json!([{"variant_id": bought, "quantity": 1}, {"variant_id": given, "quantity": 1}]);
            let body = json!({"org_id": branch, "lines": lines});
            minor(&ok(&app, who, "POST", "/promotions/evaluate", Some(body)).await, "discount_minor")
        };
        assert_eq!((off("boss", &within).await, off("boss", &beyond).await), (90_000, 45_000));
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        assert_eq!((off("north", &within).await, off("north", &beyond).await), (90_000, 45_000));
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(&app).await;
        assert_eq!((off("boss", &within).await, off("boss", &beyond).await), (90_000, 45_000));
    })
    .await
    .unwrap();
}

/// Quà là combo, hay món chưa xếp nhóm thuế: thuế đã trả khi mua vào vẫn phải tính. Cả ba món quà đều tốn 54.000 hay hơn, quá hạn mức 50.000.
#[tokio::test]
async fn qua_khong_co_nhom_thue_rieng() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        let single = costing(&store, &store.house, "MOT", 90_000, 50_000).await;
        let x = costing(&store, &store.house, "X", 50_000, 25_000).await;
        let y = costing(&store, &store.house, "Y", 50_000, 25_000).await;
        let body = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Bộ"}], "variants": [{"sku": "BO", "price": {"amount_minor": 90_000}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let (uri, set) = (format!("/catalog/products/{}", id(&made)), id(&made["variants"][0]));
        let inside = json!({"components": [{"variant_id": x, "quantity": 1}, {"variant_id": y, "quantity": 1}]});
        ok(&store, "boss", "PUT", &format!("{uri}/variants/{set}/components"), Some(inside)).await;
        ok(&store, "boss", "POST", &format!("{uri}/put-on-sale"), None).await;
        for given in [&single, &set] {
            declares(&store, root(&store).as_uuid(), &a, given).await;
            let trial = store.tries(&[(&a, 1), (given, 1)], json!({})).await;
            assert_eq!(minor(&trial, "discount_minor"), 45_000, "{trial}");
        }
    })
    .await
    .unwrap();
}

/// Quà có bị hạ hay không thì ai thử giỏ cũng thấy, nên ai soạn được chương trình tuỳ ý mà khai được theo giá vốn thì dò ra giá vốn: phải là người được xem giá vốn.
#[tokio::test]
async fn khai_theo_gia_von_thi_phai_duoc_xem_gia_von() {
    TestDatabase::run(async |test| {
        let own = ["promotions.read", "promotions.write", "promotions.publish", "catalog.read"];
        let app = people(builder(test)).user("mkt", 0x3333, &own);
        let store = stock_up(app.build().await.unwrap()).await;
        let a = store.goods("A", 100_000).await;
        let given = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        let change = json!({"include": only(&[&a]), "gifts": only(&[&given]),
            "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1}});
        let body = json!({"program": plan(change)});
        let made = id(&ok(&store, "mkt", "POST", "/promotions/programs", Some(body)).await);
        let uri = format!("/promotions/programs/{made}/legal");
        let legal = json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"});
        let (status, answer) = call(&store, "mkt", "PUT", &uri, Some(legal.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        // Khai trường hợp khác thì không cần; người xem được giá vốn thì khai được, và người kia giữ nguyên lời khai đó được.
        ok(&store, "mkt", "PUT", &uri, Some(json!({"exemption": null}))).await;
        ok(&store, "boss", "PUT", &uri, Some(legal.clone())).await;
        ok(&store, "mkt", "PUT", &uri, Some(legal.clone())).await;
        // Miễn phí giao không được đối chiếu với kho.
        let free = json!({"benefit": {"kind": "shipping_percent", "percent": "100"}});
        let body = json!({"program": plan(free)});
        let made = id(&ok(&store, "mkt", "POST", "/promotions/programs", Some(body)).await);
        ok(&store, "mkt", "PUT", &format!("/promotions/programs/{made}/legal"), Some(legal)).await;
    })
    .await
    .unwrap();
}

/// Kho ở nút gốc phục vụ cả nhánh, nên chỉ được xem giá vốn ở nhánh thì chưa đủ.
#[tokio::test]
async fn xem_gia_von_o_nhanh_thi_chua_khai_duoc() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let own = [
            "promotions.read",
            "promotions.write",
            "promotions.publish",
            "catalog.read",
            "inventory.costs.read",
        ];
        let own = own.map(|name| (name, Scope::Subtree));
        let app = people(builder(test)).member("north", 0x4444, tree.a, &own);
        let store = stock_up(app.build().await.unwrap()).await;
        let org = tree.plant(&store.default_tenant()).await.a.as_uuid();
        let a = store.goods("A", 100_000).await;
        let given = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        let change = json!({"include": only(&[&a]), "gifts": only(&[&given]),
            "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1}});
        let body = json!({"org_id": org, "program": plan(change)});
        let made = id(&ok(&store, "north", "POST", "/promotions/programs", Some(body)).await);
        let uri = format!("/promotions/programs/{made}/legal");
        let legal = json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"});
        let (status, answer) = call(&store, "north", "PUT", &uri, Some(legal.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        ok(&store, "boss", "PUT", &uri, Some(legal)).await;
    })
    .await
    .unwrap();
}

/// Người không được xem giá vốn sửa nội dung và "giữ lời khai" cùng một lúc: lời khai không bao giờ dính vào nội dung họ vừa soạn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sua_va_giu_loi_khai_dong_thoi() {
    TestDatabase::run(async |test| {
        let own = ["promotions.read", "promotions.write", "promotions.publish", "catalog.read"];
        let app = people(builder(test)).user("mkt", 0x3333, &own);
        let store = stock_up(app.build().await.unwrap()).await;
        let a = store.goods("A", 100_000).await;
        let given = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        let content = |buy: i64| {
            let change = json!({"include": only(&[&a]), "gifts": only(&[&given]),
                "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": buy, "get_quantity": 1}});
            Some(json!({"program": plan(change)}))
        };
        let made = id(&ok(&store, "boss", "POST", "/promotions/programs", content(1)).await);
        let uri = format!("/promotions/programs/{made}");
        let legal_uri = format!("{uri}/legal");
        let legal = json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"});
        for buy in 2..22 {
            ok(&store, "boss", "PUT", &legal_uri, Some(legal.clone())).await;
            tokio::join!(
                ok(&store, "mkt", "PUT", &uri, content(buy)),
                call(&store, "mkt", "PUT", &legal_uri, Some(legal.clone())),
            );
            let seen = get(&store, &uri).await;
            assert_eq!(seen["benefit"]["buy_quantity"], json!(buy));
            assert_eq!(seen["legal"]["exemption"], "none", "{buy}");
        }
    })
    .await
    .unwrap();
}

/// Giá vốn là bình quân của mọi kho mà nơi bán lấy được hàng, có cả kho của chi nhánh: được xem giá vốn ở riêng nút gốc thì chưa đủ, phải là ở gốc và mọi nút dưới.
#[tokio::test]
async fn xem_gia_von_o_rieng_nut_goc_thi_chua_khai_duoc() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).publish_users().build().await.unwrap();
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        for (who, user, depth) in [
            ("unit", 0x4441, Scope::Unit),
            ("own", 0x4442, Scope::Own),
            ("below", 0x4443, Scope::Subtree),
        ] {
            let own = ["promotions.read", "promotions.write", "promotions.publish", "catalog.read"];
            let own = own.map(|name| (name.to_owned(), Grant::new(tree.root, Scope::Subtree)));
            let costs = ("inventory.costs.read".to_owned(), Grant::new(tree.root, depth));
            let person =
                Principal::with_grants(Uuid::from_u128(user), own.into_iter().chain([costs]));
            app.users().set(who, person.in_tenant(tenant.id()));
        }
        let store = stock_up(app).await;
        let branch = tree.a.as_uuid();
        // Kho của chi nhánh, phục vụ mọi nút: người chỉ xem được giá vốn ở gốc thì kho không cho thấy giá ở đây.
        let body = json!({"code": "KA", "name": "Kho A", "org_id": branch, "serves": "everyone"});
        let house = id(&ok(&store, "boss", "POST", "/inventory/warehouses", Some(body)).await);
        let a = store.goods("A", 100_000).await;
        let given = costing(&store, &house, "QUA", 90_000, 46_297).await;
        let asked = format!("/inventory/unit-costs?variant_ids={given}");
        assert_eq!(get_as(&store, "unit", &asked).await, json!([]));
        let made = drafts(&store, "boss", gives(&a, &given)).await;
        let uri = format!("/promotions/programs/{made}/legal");
        for who in ["unit", "own"] {
            let (status, answer) = call(&store, who, "PUT", &uri, Some(at_cost())).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {answer}");
            assert_eq!(answer["code"], "promotions.costs_of_all_units_needed", "{who}");
        }
        ok(&store, "below", "PUT", &uri, Some(at_cost())).await;
    })
    .await
    .unwrap();
}

/// Khai lúc gói chưa có kho thì không ai xét quyền xem giá vốn, nên thêm kho vào gói rồi thì lời khai đó vẫn đứng một mình. Người được xem giá vốn khai lại thì mới đối chiếu.
#[tokio::test]
async fn khai_truoc_khi_co_kho_thi_khong_doi_chieu() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let own = ["promotions.read", "promotions.write", "promotions.publish", "catalog.read"];
        let app = builder(test).tenant("acme").plans(&plans);
        let app = app.user_in("acme", "boss", BOSS, &everything());
        let app = app.user_in("acme", "mkt", 0x3333, &own).build().await.unwrap();
        let tenant = app.tenant("acme").await.unwrap();
        let org = root_of(tenant.id()).as_uuid();
        let store = stock_up_at(app, org).await;
        let a = store.goods("A", 100_000).await;
        let given = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        let without = ["content", "catalog", "customers", "orders", "promotions"];
        let with = ["content", "catalog", "customers", "inventory", "orders", "promotions"];
        plans.set_modules(tenant.id(), &without);
        let mut change = gives(&a, &given);
        change["org_id"] = json!(org);
        let made = drafts(&store, "mkt", change).await;
        let uri = format!("/promotions/programs/{made}");
        ok(&store, "mkt", "PUT", &format!("{uri}/legal"), Some(at_cost())).await;
        ok(&store, "mkt", "POST", &format!("{uri}/activate"), None).await;
        plans.set_modules(tenant.id(), &with);
        let off = async || {
            let lines =
                json!([{"variant_id": a, "quantity": 1}, {"variant_id": given, "quantity": 1}]);
            let body = json!({"org_id": org, "lines": lines});
            let seen = ok(&store, "mkt", "POST", "/promotions/evaluate", Some(body)).await;
            minor(&seen, "discount_minor")
        };
        assert_eq!(off().await, 90_000, "lời khai chưa ai xét quyền thì không được đối chiếu");
        // Giữ lời khai không phải là xét lại quyền.
        let paused = Some(json!({"reason": "other"}));
        ok(&store, "mkt", "POST", &format!("{uri}/pause"), paused.clone()).await;
        ok(&store, "mkt", "PUT", &format!("{uri}/legal"), Some(at_cost())).await;
        ok(&store, "mkt", "POST", &format!("{uri}/activate"), None).await;
        assert_eq!(off().await, 90_000);
        let check = get_as(&store, "mkt", &format!("{uri}/check")).await;
        assert!(check.to_string().contains("cost_not_compared"), "{check}");
        // Người được xem giá vốn khai lại, rồi người kia giữ nguyên: vẫn đối chiếu.
        for who in ["boss", "mkt"] {
            ok(&store, "mkt", "POST", &format!("{uri}/pause"), paused.clone()).await;
            ok(&store, who, "PUT", &format!("{uri}/legal"), Some(at_cost())).await;
            ok(&store, "mkt", "POST", &format!("{uri}/activate"), None).await;
            assert_eq!(off().await, 45_000, "{who}");
        }
        let check = get_as(&store, "mkt", &format!("{uri}/check")).await;
        assert!(!check.to_string().contains("cost_not_compared"), "{check}");
    })
    .await
    .unwrap();
}

/// Lời khai có từ khi gói chưa có kho mà quà nêu theo danh mục: ghi lại cũng chưa đối chiếu, và lời nhắc nói phải nêu từng món; sửa như vậy rồi khai lại thì đối chiếu.
#[tokio::test]
async fn loi_khai_cu_cua_qua_theo_danh_muc() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let app = builder(test).tenant("acme").plans(&plans);
        let app = app.user_in("acme", "boss", BOSS, &everything()).build().await.unwrap();
        let tenant = app.tenant("acme").await.unwrap();
        let org = root_of(tenant.id()).as_uuid();
        let store = stock_up_at(app, org).await;
        let a = store.goods("A", 100_000).await;
        let given = costing(&store, &store.house, "QUA", 90_000, 46_297).await;
        let body = json!({"translations": [{"locale": "vi", "name": "Quà"}]});
        let kind = id(&ok(&store, "boss", "POST", "/catalog/categories", Some(body)).await);
        plans
            .set_modules(tenant.id(), &["content", "catalog", "customers", "orders", "promotions"]);
        let mut wide = gives(&a, &given);
        wide["org_id"] = json!(org);
        wide["program"]["gifts"] = json!([{"kind": "category", "id": kind}]);
        let uri = format!("/promotions/programs/{}", drafts(&store, "boss", wide).await);
        let legal = format!("{uri}/legal");
        ok(&store, "boss", "PUT", &legal, Some(at_cost())).await;
        plans.set_modules(
            tenant.id(),
            &["content", "catalog", "customers", "inventory", "orders", "promotions"],
        );
        let seen = ok(&store, "boss", "PUT", &legal, Some(at_cost())).await;
        assert_eq!(seen["legal"]["cost_compared"], false);
        let check = get_as(&store, "boss", &format!("{uri}/check")).await.to_string();
        assert!(check.contains("cost_not_compared") && check.contains("name each gift"), "{check}");
        ok(&store, "boss", "PUT", &uri, Some(gives(&a, &given))).await;
        let seen = ok(&store, "boss", "PUT", &legal, Some(at_cost())).await;
        assert_eq!(seen["legal"]["cost_compared"], true);
        let check = get_as(&store, "boss", &format!("{uri}/check")).await.to_string();
        assert!(!check.contains("cost_not_compared"), "{check}");
    })
    .await
    .unwrap();
}

/// Quà nêu theo danh mục thì người sửa danh mục thêm được món vào, và món mới cũng bị đối chiếu với giá vốn mà người khai chưa từng xét: phải nêu từng món.
#[tokio::test]
async fn qua_theo_danh_muc_thi_khong_khai_theo_gia_von() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        let body = json!({"translations": [{"locale": "vi", "name": "Quà"}]});
        let kind = id(&ok(&store, "boss", "POST", "/catalog/categories", Some(body)).await);
        let group = json!([{"kind": "category", "id": kind}]);
        let mut wide = gives(&a, &a);
        wide["program"]["gifts"] = group.clone();
        // Không nêu quà riêng: quà là chính những món phải mua.
        let mut same = gives(&a, &a);
        (same["program"]["gifts"], same["program"]["include"]) = (json!([]), group);
        let mut every = same.clone();
        every["program"]["include"] = json!([]);
        for body in [wide, same, every] {
            let made = drafts(&store, "boss", body).await;
            let uri = format!("/promotions/programs/{made}/legal");
            let (status, answer) = call(&store, "boss", "PUT", &uri, Some(at_cost())).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
            assert_eq!(problems(&answer), ["exemption:gifts_not_named"]);
        }
    })
    .await
    .unwrap();
}
