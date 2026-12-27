//! Số câu truy vấn của mọi đường đọc không theo số sản phẩm; và SQLite không quét cả bảng ở đường nào.

use super::*;
use crate::api::{Catalog, PriceQuery};
use crate::price_plans::tests::{at, variant};
use crate::tests::{ok, on_sale, pan, simple};
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::currency::Currency;

/// Thêm hàng số `from..to`, mỗi hàng có mọi thứ: danh mục, thương hiệu, thuộc tính, giá riêng, combo, gợi ý, giấy tờ, bộ sưu tập, lệnh ẩn…
async fn seed(app: &TestApp, tree: &Tree, from: usize, to: usize) {
    let mut last: Option<Value> = None;
    for number in from..to {
        let top =
            category_at(app, "ada", &format!("Loại {number}"), tree.root.as_uuid(), None).await;
        let low =
            category_at(app, "ada", &format!("Nhánh {number}"), tree.root.as_uuid(), Some(&top))
                .await;
        let brand =
            ok(app, "POST", "/brands", Some(json!({"name": format!("Hãng {number}")}))).await;
        let code = format!("tt{number}");
        let attribute = json!({"kind": "choice", "code": code, "names": {"vi": code}, "filterable": true, "visible": true, "choices": [{"code": "x", "names": {"vi": "x"}}]});
        ok(app, "POST", "/attributes", Some(attribute)).await;
        let mut body = pan();
        for (index, sku) in ["a", "b"].iter().enumerate() {
            body["variants"][index]["sku"] = json!(format!("P{number}{sku}"));
            body["variants"][index].as_object_mut().unwrap().remove("barcode");
        }
        body["translations"] = json!([{"locale": "vi", "name": format!("Hàng {number}")}, {"locale": "en", "name": format!("Thing {number}")}]);
        body["category_ids"] = json!([low, top]);
        body["brand_id"] = brand["id"].clone();
        body["org_id"] = json!((if number % 2 == 0 { tree.root } else { tree.a }).as_uuid());
        let made = on_sale(app, "ada", body).await;
        let uri = format!("/products/{}", id(&made));
        ok(app, "PATCH", &format!("{uri}/attributes"), Some(json!({"values": {(code): "x"}})))
            .await;
        ok(app, "PUT", &format!("{uri}/warranty"), Some(json!({"covered": false}))).await;
        ok(app, "PATCH", &uri, Some(json!({"translations": [{"locale": "vi", "name": format!("Hàng {number}"), "slug": format!("h-{number}")}]}))).await;
        for more in [
            json!({"org_id": tree.a.as_uuid()}),
            json!({"starts_at": at(20, 0), "ends_at": at(21, 0)}),
        ] {
            let mut change =
                json!({"items": [{"variant_id": variant(&made), "amount_minor": 1_000 + number}]});
            for (key, value) in more.as_object().unwrap() {
                change[key] = value.clone();
            }
            ok(app, "POST", "/price-changes", Some(change)).await;
        }
        let list =
            ok(app, "POST", "/price-lists", Some(json!({"name": format!("Bảng {number}")}))).await;
        let change = json!({"price_list_id": list["id"], "items": [{"variant_id": variant(&made), "amount_minor": 900 + number}]});
        ok(app, "POST", "/price-changes", Some(change)).await;
        let mut set = simple(&format!("Bộ {number}"), &format!("B{number}"));
        set["kind"] = json!("bundle");
        set["org_id"] = made["org_id"].clone();
        let set = ok(app, "POST", "/products", Some(set)).await;
        let slot =
            format!("/products/{}/variants/{}/components", id(&set), id(&set["variants"][0]));
        ok(app, "PUT", &slot, Some(json!({"components": [{"variant_id": variant(&made)}]}))).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&set)), None).await;
        if let Some(last) = last.as_ref().filter(|_| number % 2 == 0) {
            ok(
                app,
                "PUT",
                &format!("/products/{}/related", id(last)),
                Some(json!({"similar": [made["id"]]})),
            )
            .await;
        }
        let row = json!({"translations": [{"locale": "vi", "name": format!("Sưu tập {number}")}], "org_id": made["org_id"], "product_ids": [made["id"]]});
        ok(app, "POST", "/collections", Some(row)).await;
        ok(app, "POST", "/documents", Some(json!({"kind": "giay", "number": format!("{number}"), "issuer": "x", "product_ids": [made["id"]]}))).await;
        ok(
            app,
            "POST",
            "/rules",
            Some(json!({"kind": "min_age", "years": 16, "reason": "x", "category_id": top})),
        )
        .await;
        ok(
            app,
            "POST",
            "/synonyms",
            Some(json!({"terms": [format!("tu{number}"), format!("word{number}")]})),
        )
        .await;
        let hidden =
            on_sale(app, "ada", simple(&format!("Ẩn {number}"), &format!("A{number}"))).await;
        let order = json!({"source": "self_found", "reason": "other", "basis": "x"});
        ok(app, "POST", &format!("/products/{}/restrictions", id(&hidden)), Some(order)).await;
        let trashed = ok(
            app,
            "POST",
            "/products",
            Some(simple(&format!("Rác {number}"), &format!("R{number}"))),
        )
        .await;
        ok(app, "DELETE", &format!("/products/{}", id(&trashed)), None).await;
        last = Some(made);
    }
    // Vài thứ dùng chung chứa mọi hàng.
    let all = ok(app, "GET", "/products?limit=100&status=active", None).await;
    let all = all
        .as_array()
        .unwrap()
        .iter()
        .filter(|one| one["org_id"] == json!(tree.root.as_uuid()) && one["kind"] == "physical");
    let all: Vec<Value> = all.map(|one| one["id"].clone()).collect();
    let some: Vec<Value> = all.iter().take(30).cloned().collect();
    let first = id(&json!({"id": all.last().unwrap()}));
    let others: Vec<Value> =
        some.iter().filter(|one| one.as_str().unwrap() != first).cloned().collect();
    ok(app, "PUT", &format!("/products/{first}/related"), Some(json!({"similar": others}))).await;
    let sets = ok(app, "GET", "/collections?limit=100", None).await;
    let one = sets
        .as_array()
        .unwrap()
        .iter()
        .find(|one| one["translations"][0]["name"] == "Sưu tập 0")
        .unwrap();
    ok(
        app,
        "PUT",
        &format!("/collections/{}/products", id(one)),
        Some(json!({"product_ids": all})),
    )
    .await;
}

/// Bỏ các câu phụ của trần thời gian trên PostgreSQL.
fn real(statements: Vec<String>) -> Vec<String> {
    let helper = |one: &String| {
        one.contains("statement_timeout")
            || one.contains("pg_backend_pid")
            || one.starts_with("SET ")
            || one == "BEGIN"
            || one == "COMMIT"
            || one == "ROLLBACK"
    };
    statements.into_iter().filter(|one| !helper(one)).collect()
}

const PUBLIC: [&str; 26] = [
    "/products?locale=vi&limit=100",
    "/products?locale=vi&limit=100&sort=price",
    "/products?locale=vi&limit=100&site=a&sort=price",
    "/products?locale=vi&limit=100&q=hang",
    "/products?locale=vi&limit=100&attributes=size:24",
    "/products?locale=vi&limit=100&attributes=size:24&sort=price&price_max=900000",
    "/products?locale=vi&limit=100&count=true",
    "/products?locale=vi&limit=100&in_stock=true",
    "/products?locale=vi&limit=100&in_stock=true&sort=price",
    "/product-filters?locale=vi",
    "/product-filters?locale=vi&attributes=size:24",
    "/product-suggestions?locale=vi&q=ha",
    "/products/h-0?locale=vi",
    "/products/h-0/related?locale=vi",
    "/products/bo-0?locale=vi",
    "/categories?locale=vi&limit=100",
    "/categories/loai-0?locale=vi",
    "/brands/hang-0?locale=vi",
    "/collections?locale=vi&limit=100",
    "/collections/suu-tap-0?locale=vi",
    "/collections/suu-tap-0/products?locale=vi&limit=100",
    "/collections/suu-tap-0/products?locale=vi&limit=100&sort=price",
    "/resolve?path=/san-pham/h-0",
    "/resolve?path=/san-pham/hang-0",
    "/sitemap.xml?locale=vi",
    "/sitemap.xml",
];

const ADMIN: [&str; 23] = [
    "/products?limit=100",
    "/products?limit=100&q=hang",
    "/products?limit=100&status=active",
    "/products?limit=100&stock=in_stock",
    "/products?limit=100&stock=out_of_stock",
    "/categories?limit=100",
    "/brands?limit=100",
    "/attributes?limit=100",
    "/collections?limit=100",
    "/documents?limit=100",
    "/price-history?limit=100",
    "/price-plans?limit=100",
    "/price-lists?limit=100",
    "/restrictions?limit=100",
    "/restrictions?limit=100&active=true",
    "/sale-issues?limit=100",
    "/synonyms?limit=100",
    "/trash/products?limit=100",
    "/bundles?limit=100",
    "/bundles?limit=100&unavailable=true",
    "/rules?limit=100",
    "/rules/law",
    "/addresses",
];

async fn measure(app: &TestApp) -> BTreeMap<String, Vec<String>> {
    let mut found = BTreeMap::new();
    for round in 0..2 {
        // Lượt đầu làm nóng bộ nhớ đệm cài đặt.
        for uri in PUBLIC {
            let (answer, statements) = app.statements(page(app, "acme", uri)).await;
            assert_eq!(answer.0, 200, "{uri}: {}", answer.1);
            if round == 1 {
                found.insert(format!("public {uri}"), real(statements));
            }
        }
        for uri in ADMIN {
            let (_, statements) = app.statements(ok(app, "GET", uri, None)).await;
            if round == 1 {
                found.insert(uri.to_owned(), real(statements));
            }
        }
        for uri in ["find?q=hang&limit=20", "find?q=loai&limit=20", "figures?limit=100"] {
            let ask = app.get(&format!("/api/v1/kernel/{uri}")).token("ada").send();
            let (answer, statements) = app.statements(ask).await;
            let body: Value = answer.unwrap().json();
            // Nguồn hỏng hay quá giờ vẫn là 200, chỉ nêu tên ở đây.
            match body["data"].as_array() {
                Some(figures) => {
                    let of = |one: &&Value| one["id"].as_str().unwrap().starts_with("catalog.");
                    let ours: Vec<&Value> = figures.iter().filter(of).collect();
                    assert_eq!(ours.len(), 3, "{body}");
                    assert!(ours.iter().all(|one| one["available"] == true), "{body}");
                }
                None => {
                    assert_eq!(body["data"]["incomplete"], json!([]), "{body}");
                    assert_ne!(body["data"]["groups"], json!([]), "{body}");
                }
            }
            if round == 1 {
                found.insert(format!("kernel {uri}"), real(statements));
            }
        }
        let tenant = app.tenant("acme").await.unwrap();
        let ids: Vec<Uuid> = {
            use autoxide_kernel::db::Queries as _;
            let read = tenant.db().read_latest();
            read.find::<crate::entity::Variant>()
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|one| one.id)
                .collect()
        };
        let products: Vec<Uuid> = {
            use autoxide_kernel::db::Queries as _;
            let read = tenant.db().read_latest();
            read.find::<crate::entity::Product>()
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|one| one.id)
                .collect()
        };
        let catalog = app.api::<dyn Catalog>().unwrap();
        let ids = &ids[..ids.len().min(500)];
        let mut api = Vec::new();
        api.push((
            "variants",
            app.statements(async { catalog.variants(&tenant, ids, None).await.unwrap().len() })
                .await,
        ));
        let query = PriceQuery::new(root_of(tenant.id()), Currency::VND, ids);
        api.push((
            "list_prices",
            app.statements(async { catalog.list_prices(&tenant, query).await.unwrap().len() })
                .await,
        ));
        api.push((
            "products",
            app.statements(async { catalog.products(&tenant, &products).await.unwrap().len() })
                .await,
        ));
        api.push((
            "bundle_components",
            app.statements(async { catalog.bundle_components(&tenant, ids).await.unwrap().len() })
                .await,
        ));
        api.push((
            "sale_conditions",
            app.statements(async {
                catalog.sale_conditions(&tenant, ids, None).await.unwrap().len()
            })
            .await,
        ));
        api.push((
            "digital_goods",
            app.statements(async { catalog.digital_goods(&tenant, ids).await.unwrap().len() })
                .await,
        ));
        if round == 1 {
            for (name, (_, statements)) in api {
                found.insert(format!("api {name}"), real(statements));
            }
        }
    }
    found
}

#[tokio::test]
async fn so_cau_khong_theo_so_san_pham() {
    TestDatabase::run(async |test| {
        test.clock().set(at(8, 0));
        let (app, tree) = acme(test).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}});
        for (name, value) in [("content.sites", sites.to_string()), ("content.site_url", "https://example.com".to_owned())] {
            let put = app.put(&format!("/api/v1/kernel/settings/{name}")).token("ada").json(json!({"value": value})).send().await.unwrap();
            assert!(put.status_code().is_success());
        }
        let size = json!({"kind": "choice", "code": "size", "names": {"vi": "Cỡ"}, "filterable": true, "choices": [{"code": "24", "names": {"vi": "24"}}]});
        ok(&app, "POST", "/attributes", Some(size)).await;
        seed(&app, &tree, 0, 3).await;
        settle(&app).await;
        let few = measure(&app).await;
        seed(&app, &tree, 3, 30).await;
        settle(&app).await;
        let many = measure(&app).await;
        let mut worse = Vec::new();
        for (uri, before) in &few {
            let after = &many[uri];
            if after.len() > before.len() + 2 {
                let mut count: BTreeMap<String, usize> = BTreeMap::new();
                for one in after {
                    *count.entry(one.chars().take(220).collect()).or_default() += 1;
                }
                let most = count.into_iter().max_by_key(|(_, count)| *count);
                worse.push(format!("{uri}: {} -> {}; nhiều nhất {most:?}", before.len(), after.len()));
            }
        }
        assert!(worse.is_empty(), "{worse:#?}");
    })
    .await
    .unwrap();
}

/// Sitemap: không đăng nhập, đọc cả cửa hàng, nên câu của nó phải có trần thời gian như danh sách và bộ đếm. Chỉ thấy được ở PostgreSQL: core
/// gửi kèm một câu `pg_backend_pid` cho mỗi câu có trần.
#[tokio::test]
async fn sitemap_co_tran_thoi_gian() {
    TestDatabase::run(async |test| {
        if test.backend() == DatabaseBackend::Sqlite {
            return;
        }
        test.clock().set(at(8, 0));
        let (app, tree) = acme(test).await;
        roundtrip::fill(&app, &tree).await;
        for uri in ["/products?locale=vi", "/product-filters?locale=vi", "/sitemap.xml"] {
            let (_, statements) = app.statements(page(&app, "acme", uri)).await;
            let limits = statements.iter().filter(|one| one.contains("pg_backend_pid")).count();
            assert!(limits > 0, "{uri}: {} câu, không câu nào có trần thời gian", statements.len());
        }
    })
    .await
    .unwrap();
}
