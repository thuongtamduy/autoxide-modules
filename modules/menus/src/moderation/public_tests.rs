//! Trạng thái công khai mà bộ quét nhận được là điều website đang hiện: hạn của nhãn, và mục mà đích của nó người đọc thấy được.

use std::collections::BTreeMap;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::content::{ContentRecord, Want};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

async fn app(test: &TestDatabase) -> TestApp {
    let ada = [
        "menus.read",
        "menus.write",
        "content.read",
        "content.write",
        "content.publish",
        "content.manage",
        "catalog.read",
        "catalog.write",
        "catalog.manage",
        "catalog.publish",
        "catalog.prices.write",
        "catalog.restrictions.manage",
    ];
    TestApp::builder(test)
        .user("ada", 0xada, &ada)
        .user("sam", 0x5a3, &["kernel.settings.manage"])
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(content::module())
        .module(crate::module())
        .module(::catalog::module())
        .build()
        .await
        .unwrap()
}

async fn load(app: &TestApp, kind: &str, id: &str) -> ContentRecord {
    let contents = app.modules().contents();
    let ids = [Uuid::try_parse(id).unwrap()];
    let found = contents.load(&app.default_tenant(), kind, &ids, Want::TextsAndPictures).await;
    found.unwrap().remove(0)
}

async fn ok(app: &TestApp, method: &str, uri: &str, body: Value) -> String {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1{uri}")).token("ada");
    request = request.header("if-match", "*");
    if !body.is_null() {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
    answer.json()["data"]["id"].as_str().unwrap_or_default().to_owned()
}

async fn menu(app: &TestApp) -> String {
    ok(app, "POST", "/menus", json!({"name": "Chính", "location": "header", "locale": "vi"})).await
}

/// Chữ → công khai hay không, của trường `field`.
async fn told(app: &TestApp, menu: &str, field: &str) -> BTreeMap<String, bool> {
    let texts = load(app, "menus.menu", menu).await.texts.into_iter();
    texts.filter(|text| text.field == field).map(|text| (text.text, text.public)).collect()
}

fn expect(rows: &[(&str, bool)]) -> BTreeMap<String, bool> {
    rows.iter().map(|(text, public)| ((*text).to_owned(), *public)).collect()
}

#[tokio::test]
async fn nhan_theo_han() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let menu = menu(&app).await;
        let day = Duration::from_days(1);
        let (past, later) = (Timestamp::now() - day, Timestamp::now() + day);
        for (text, from, until) in
            [("nay", None, None), ("mai", Some(later), None), ("qua", None, Some(past))]
        {
            let badge = json!({"text": text, "tone": "sale", "from": from, "until": until});
            let item = json!({"label": text, "url": "/x", "badge": badge});
            ok(&app, "POST", &format!("/menus/{menu}/items"), item).await;
        }
        let expected = expect(&[("nay", true), ("mai", false), ("qua", false)]);
        assert_eq!(told(&app, &menu, "badge").await, expected);
        assert!(told(&app, &menu, "label").await.values().all(|public| *public));
    })
    .await
    .unwrap();
}

/// Đích chưa đăng, chưa mở bán thì website bỏ mục đó cùng các mục dưới nó; nhóm không còn mục nào thì cũng bỏ.
#[tokio::test]
async fn muc_theo_dich_cua_no() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let menu = menu(&app).await;
        let add = async |label: &str, more: Value| {
            let mut item = json!({"label": label, "feature": {"title": format!("ô {label}")}});
            item.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            ok(&app, "POST", &format!("/menus/{menu}/items"), item).await
        };
        let post = json!({"kind": "post", "locale": "vi", "title": "Sắp ra mắt", "slug": "bai"});
        let post = ok(&app, "POST", "/content/entries", post).await;
        let product = json!({"kind": "physical", "translations": [{"locale": "vi", "name": "Mới"}],
            "variants": [{"sku": "M", "price": {"amount_minor": 1}}]});
        let product = ok(&app, "POST", "/catalog/products", product).await;
        let brand = ok(&app, "POST", "/catalog/brands", json!({"name": "Mộc"})).await;
        add("link", json!({"url": "/x"})).await;
        let of_post = add("bài", json!({"entry_id": post})).await;
        add("dưới bài", json!({"url": "/y", "parent_id": of_post})).await;
        let group = add("nhóm", json!({})).await;
        let of_product = json!({"catalog": {"kind": "product", "id": product}, "parent_id": group});
        add("hàng", of_product).await;
        add("hiệu", json!({"catalog": {"kind": "brand", "id": brand}})).await;
        let hidden = [
            ("link", true),
            ("hiệu", true),
            ("bài", false),
            ("dưới bài", false),
            ("nhóm", false),
            ("hàng", false),
        ];
        assert_eq!(told(&app, &menu, "label").await, expect(&hidden));
        let features = told(&app, &menu, "feature_title").await;
        assert_eq!((features["ô link"], features["ô bài"]), (true, false));

        ok(&app, "POST", &format!("/content/entries/{post}/publish"), Value::Null).await;
        ok(&app, "POST", &format!("/catalog/products/{product}/put-on-sale"), Value::Null).await;
        assert!(told(&app, &menu, "label").await.values().all(|public| *public));
    })
    .await
    .unwrap();
}

/// Ảnh của ô nổi bật ra website cùng mục của nó: mục chưa hiện thì ảnh cũng chưa.
#[tokio::test]
async fn anh_noi_bat_theo_muc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let menu = menu(&app).await;
        let post = json!({"kind": "post", "locale": "vi", "title": "Sắp ra mắt", "slug": "bai"});
        let post = ok(&app, "POST", "/content/entries", post).await;
        let (seen, waiting) = (Uuid::now_v7(), Uuid::now_v7());
        for (image, to) in [(seen, json!({"url": "/x"})), (waiting, json!({"entry_id": post}))] {
            let mut item =
                json!({"label": "mục", "feature": {"title": "ô", "image_file_id": image}});
            item.as_object_mut().unwrap().extend(to.as_object().unwrap().clone());
            ok(&app, "POST", &format!("/menus/{menu}/items"), item).await;
        }
        let pictures = async || {
            let pictures = load(&app, "menus.menu", &menu).await.pictures.into_iter();
            assert!(pictures.clone().all(|one| one.field == "feature_image"));
            pictures.map(|one| (one.file_id, one.public)).collect::<BTreeMap<_, _>>()
        };
        assert_eq!(pictures().await, BTreeMap::from([(seen, true), (waiting, false)]));
        ok(&app, "POST", &format!("/content/entries/{post}/publish"), Value::Null).await;
        assert_eq!(pictures().await, BTreeMap::from([(seen, true), (waiting, true)]));
    })
    .await
    .unwrap();
}

/// Menu của một nhánh chỉ ra website của nhánh đó (hay website dưới nó): đích bị ẩn riêng ở đó thì mục của nó không hiện ở đâu cả.
#[tokio::test]
async fn menu_cua_nhanh_theo_website_cua_nhanh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let unit = || OrgId::from_uuid(Uuid::now_v7());
        let (a, below, bare) = (unit(), unit(), unit());
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        for (unit, parent) in [(a, root), (below, a), (bare, root)] {
            OrgTree::insert(&write, tenant.id(), unit, parent, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let product = json!({"kind": "physical", "translations": [{"locale": "vi", "name": "Mới"}],
            "variants": [{"sku": "M", "price": {"amount_minor": 1}}]});
        let product = ok(&app, "POST", "/catalog/products", product).await;
        ok(&app, "POST", &format!("/catalog/products/{product}/put-on-sale"), Value::Null).await;
        let mut menus = Vec::new();
        for (org, name) in [(root, "Chung"), (a, "Nhánh A"), (bare, "Chưa có website")] {
            let menu = json!({"name": name, "location": "header", "locale": "vi", "org_id": org.as_uuid()});
            let menu = ok(&app, "POST", "/menus", menu).await;
            let item = json!({"label": "hàng", "catalog": {"kind": "product", "id": product}});
            ok(&app, "POST", &format!("/menus/{menu}/items"), item).await;
            menus.push(menu);
        }
        let shown = async || {
            let mut shown = Vec::new();
            for menu in &menus {
                shown.push(told(&app, menu, "label").await["hàng"]);
            }
            shown
        };
        let order = json!({"source": "self_found", "reason": "other", "basis": "x", "org_id": a.as_uuid()});
        assert_eq!(shown().await, [true, true, true]);
        ok(&app, "POST", &format!("/catalog/products/{product}/restrictions"), order).await;
        // Website đứng ở chính nhánh, rồi chỉ ở một nút dưới nó.
        for at in [a, below] {
            let sites = json!({"a": {"org_id": at.as_uuid()}}).to_string();
            let uri = "/api/v1/kernel/settings/content.sites";
            let put = app.put(uri).token("sam").json(json!({"value": sites})).send().await.unwrap();
            assert!(put.status_code().is_success(), "{}", put.text());
            assert_eq!(shown().await, [true, false, true]);
        }
    })
    .await
    .unwrap();
}

/// Nạp nhiều menu một lúc, cộng lại trỏ tới nhiều trang của `catalog` hơn một lần hỏi cho phép.
#[tokio::test]
async fn nhieu_menu_nhieu_trang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let brand = ok(&app, "POST", "/catalog/brands", json!({"name": "Mộc"})).await;
        let mut menus = Vec::new();
        for at in 0..2 {
            let menu = json!({"name": "Chính", "location": format!("vi-tri-{at}"), "locale": "vi"});
            menus.push(ok(&app, "POST", "/menus", menu).await);
        }
        let item = json!({"label": "hiệu", "catalog": {"kind": "brand", "id": brand}});
        ok(&app, "POST", &format!("/menus/{}/items", menus[1]), item).await;
        let tenant = app.default_tenant();
        let ids: Vec<Uuid> = menus.iter().map(|id| Uuid::try_parse(id).unwrap()).collect();
        let write = tenant.db().begin_write().await.unwrap();
        let find = write.find::<crate::entity::Item>();
        let one = find.one().await.unwrap().unwrap();
        let rows = (0..=::catalog::api::MAX_IDS).map(|_| crate::entity::Item {
            id: Uuid::now_v7(),
            menu_id: ids[0],
            label: "không còn".to_owned(),
            catalog_id: Some(Uuid::now_v7()),
            ..one.clone()
        });
        for chunk in rows.collect::<Vec<_>>().chunks(100) {
            write.insert_many(chunk.to_vec()).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        let contents = app.modules().contents();
        let found =
            contents.load(&tenant, "menus.menu", &ids, Want::TextsAndPictures).await.unwrap();
        for menu in found {
            let expected = menu.id == ids[1];
            let mut labels = menu.texts.iter().filter(|text| text.field == "label");
            assert!(labels.all(|text| text.public == expected));
        }
    })
    .await
    .unwrap();
}

/// Khách chỉ còn bật tiếng Việt.
async fn only_vietnamese(app: &TestApp, name: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let answer = app.put(&uri).token("sam").json(json!({"value": "vi"})).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
}

/// Ngôn ngữ khách đã tắt thì website không trả menu của nó.
#[tokio::test]
async fn ngon_ngu_da_tat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let menu = json!({"name": "Main", "location": "header", "locale": "en"});
        let menu = ok(&app, "POST", "/menus", menu).await;
        ok(&app, "POST", &format!("/menus/{menu}/items"), json!({"label": "x", "url": "/x"})).await;
        assert_eq!(told(&app, &menu, "label").await, expect(&[("x", true)]));
        only_vietnamese(&app, "menus.locales").await;
        assert_eq!(told(&app, &menu, "label").await, expect(&[("x", false)]));
    })
    .await
    .unwrap();
}
