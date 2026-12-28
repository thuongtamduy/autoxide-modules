//! Mục trỏ tới hàng hoá: bộ nhớ đệm một giờ vẫn đúng sau mỗi thay đổi và ở mỗi website, hạn cache, số câu truy vấn, đường lùi của m0006.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::SchemaSnapshot;

use self::kit::{down, up};
use super::*;

#[cfg(test)]
mod kit {
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::time::Timestamp;
    use autoxide_kernel::unstable::db::SqlQueries as _;
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestApp;

    fn migrator() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new("menus", crate::migration::all())]).unwrap()
    }

    pub(super) async fn down(app: &TestApp) -> bool {
        !migrator().down(app.database(), "menus", 1).await.unwrap().is_empty()
    }

    pub(super) async fn up(app: &TestApp) {
        migrator().up(app.database()).await.unwrap();
    }

    /// Cài đặt `name` đã là `value` mà không qua bộ kiểm lúc lưu (có từ trước, hay trang được đăng đúng lúc đang lưu); rồi lưu lại một cài đặt khác đúng
    /// như đang có, để bộ nhớ đệm của core được đọc lại và event được phát.
    pub(super) async fn stored(app: &TestApp, name: &str, value: &str) {
        let owner = app.default_tenant().id().as_uuid();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        // raw-sql: bảng của kernel không có record công khai.
        let old = "DELETE FROM kernel_tenant_settings WHERE tenant_id = :owner AND name = :name";
        write.sql(old).bind("owner", owner).bind("name", name.to_owned()).execute().await.unwrap();
        let new = "INSERT INTO kernel_tenant_settings (tenant_id, name, value, secret, updated_at) \
                   VALUES (:owner, :name, :value, :secret, :now)";
        let new = write
            .sql(new)
            .bind("owner", owner)
            .bind("name", name.to_owned())
            .bind("value", value.to_owned());
        new.bind("secret", false).bind("now", Timestamp::now()).execute().await.unwrap();
        write.commit().await.unwrap();
        super::set(app, "content.category_prefix", "/chuyen-muc").await;
        super::deliver(app).await;
    }
}

const SHOP: [&str; 9] = [
    "catalog.read",
    "catalog.write",
    "catalog.publish",
    "catalog.prices.write",
    "catalog.manage",
    "catalog.delete",
    "catalog.restrictions.manage",
    "catalog.restrictions.lift",
    "kernel.settings.manage",
];

async fn shop(test: &TestDatabase, cache: &str) -> TestApp {
    let all: Vec<&str> = EDITOR.into_iter().chain(SHOP).collect();
    TestApp::builder(test)
        .setting("APP_MENUS_PUBLIC_CACHE_SECONDS", cache)
        .setting("APP_CATALOG_LAW_PACK", "none")
        .user("ada", ADA, &all)
        .module(content::module())
        .module(crate::module())
        .module(::catalog::module())
        .build()
        .await
        .unwrap()
}

async fn ok(app: &TestApp, method: &str, uri: &str, body: Value) -> Value {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request =
        app.request(method, &format!("/api/v1{uri}")).token("ada").header("if-match", "*");
    if !body.is_null() {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
    if answer.body().is_empty() { Value::Null } else { answer.json()["data"].clone() }
}

async fn set(app: &TestApp, name: &str, value: &str) {
    ok(app, "PUT", &format!("/kernel/settings/{name}"), json!({"value": value})).await;
}

async fn deliver(app: &TestApp) {
    while app.deliver_events().await.unwrap() > 0 {}
}

fn id(value: &Value) -> String {
    value["id"].as_str().unwrap().to_owned()
}

fn both(name: &str) -> Value {
    json!([{"locale": "vi", "name": name}, {"locale": "en", "name": format!("{name} en")}])
}

async fn product(app: &TestApp, name: &str) -> String {
    let body = json!({
        "kind": "physical",
        "translations": both(name),
        "variants": [{"sku": Uuid::now_v7().to_string(), "price": {"amount_minor": 100_000}}],
    });
    let made = id(&ok(app, "POST", "/catalog/products", body).await);
    ok(app, "POST", &format!("/catalog/products/{made}/put-on-sale"), Value::Null).await;
    made
}

async fn menu(app: &TestApp, locale: &str) -> String {
    let body = json!({"name": "M", "location": "header", "locale": locale});
    id(&ok(app, "POST", "/menus", body).await)
}

async fn point(app: &TestApp, menu: &str, kind: &str, target: &str) -> String {
    let body = json!({"label": "", "catalog": {"kind": kind, "id": target}});
    id(&ok(app, "POST", &format!("/menus/{menu}/items"), body).await)
}

/// (các địa chỉ, `Cache-Control`).
async fn shown(app: &TestApp, query: &str) -> (Vec<String>, String) {
    let uri = format!("/api/v1/menus/public/header?{query}");
    let answer = app.get(&uri).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{query}: {}", answer.text());
    let body = answer.json();
    let items = body["data"]["items"].as_array().unwrap().iter();
    let links = items.map(|item| item["href"].as_str().unwrap_or("-").to_owned()).collect();
    (links, answer.header("cache-control").to_owned())
}

/// Bộ nhớ đệm một giờ: mỗi thay đổi dưới đây, sau khi giao event, phải thấy ngay ở menu của mọi website.
#[tokio::test]
async fn moi_thay_doi_deu_xoa_bo_nho_dem() {
    TestDatabase::run(async |test| {
        let app = shop(test, "3600").await;
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id()).as_uuid();
        let sites = json!({
            "a": {"org_id": root},
            "b": {"org_id": root},
            "c": {"org_id": root, "default_locale": "en", "locales": ["en", "vi"]},
        });
        set(&app, "content.sites", &sites.to_string()).await;
        set(&app, "catalog.sites", r#"{"a": {"product_prefix": "/p"}}"#).await;
        let pan = product(&app, "Chao").await;
        for locale in ["vi", "en"] {
            let menu = menu(&app, locale).await;
            point(&app, &menu, "product", &pan).await;
        }
        deliver(&app).await;
        let all = async || {
            let mut found = Vec::new();
            for query in ["", "&site=a", "&site=b", "&site=c"] {
                for locale in ["vi", "en"] {
                    let (links, _) = shown(&app, &format!("locale={locale}{query}")).await;
                    found.push(links.join(","));
                }
            }
            found
        };
        let expected = [
            "/san-pham/chao",
            "/en/san-pham/chao-en",
            "/p/chao",
            "/en/p/chao-en",
            "/san-pham/chao",
            "/en/san-pham/chao-en",
            "/vi/san-pham/chao",
            "/san-pham/chao-en",
        ];
        for _ in 0..2 {
            assert_eq!(all().await, expected);
        }
        // Trang của `content` hiện ra ở tiền tố riêng của website a (cài đặt và trang cùng lúc): a lùi về tiền tố chung.
        set(&app, "catalog.sites", "{}").await;
        deliver(&app).await;
        let page = json!({"kind": "page", "locale": "vi", "title": "p", "slug": "p"});
        let page = id(&ok(&app, "POST", "/content/entries", page).await);
        ok(&app, "POST", &format!("/content/entries/{page}/publish"), json!({})).await;
        kit::stored(&app, "catalog.sites", r#"{"a": {"product_prefix": "/p"}}"#).await;
        assert_eq!(all().await[2], "/san-pham/chao");
        ok(&app, "POST", &format!("/content/entries/{page}/unpublish"), json!({})).await;
        deliver(&app).await;
        assert_eq!(all().await, expected);
        // `content` lấy tiền tố chung: hàng dời, menu dời theo.
        kit::stored(&app, "content.post_prefix", "/san-pham").await;
        assert_eq!(all().await[0], "/san-pham-2/chao");
        set(&app, "content.post_prefix", "/bai-viet").await;
        deliver(&app).await;
        // Tiền tệ bán đổi, ẩn vì pháp lý, thùng rác.
        set(&app, "catalog.currency", "USD").await;
        deliver(&app).await;
        assert!(all().await.iter().all(String::is_empty));
        set(&app, "catalog.currency", "VND").await;
        deliver(&app).await;
        assert_eq!(all().await, expected);
        let order =
            json!({"source": "complaint", "reason": "intellectual_property", "basis": "Điều 129"});
        let done = ok(&app, "POST", &format!("/catalog/products/{pan}/restrictions"), order).await;
        deliver(&app).await;
        assert!(all().await.iter().all(String::is_empty));
        let lift = json!({"lift_reason": "Bị bác", "lift_basis": "Kết luận 12"});
        let uri = format!("/catalog/restrictions/{}/lift", id(&done["restriction"]));
        ok(&app, "POST", &uri, lift).await;
        deliver(&app).await;
        assert_eq!(all().await, expected);
        // Danh mục hàng thôi có tiếng Anh: menu tiếng Anh mất mục, không lỗi.
        set(&app, "catalog.locales", "vi").await;
        deliver(&app).await;
        let now = all().await;
        assert_eq!((now[0].as_str(), now[1].as_str()), ("/san-pham/chao", ""));
        ok(&app, "POST", &format!("/catalog/products/{pan}/stop-selling"), Value::Null).await;
        deliver(&app).await;
        assert!(all().await.iter().all(String::is_empty));
    })
    .await
    .unwrap();
}

/// Danh mục cha ẩn, thương hiệu xoá, bộ sưu tập hết giờ: menu đang giữ bỏ đúng lúc, CDN không giữ quá giờ hết.
#[tokio::test]
async fn bo_suu_tap_het_gio_va_cdn() {
    TestDatabase::run(async |test| {
        let app = shop(test, "3600").await;
        let parent = json!({"translations": both("Cha")});
        let parent = id(&ok(&app, "POST", "/catalog/categories", parent).await);
        let child = json!({"translations": both("Con"), "parent_id": parent});
        let child = id(&ok(&app, "POST", "/catalog/categories", child).await);
        let brand = id(&ok(&app, "POST", "/catalog/brands", json!({"name": "Hang"})).await);
        let ends = Timestamp::now() + Duration::from_secs(20);
        let flash = json!({"translations": both("Flash"), "ends_at": ends});
        let flash = id(&ok(&app, "POST", "/catalog/collections", flash).await);
        let menu = menu(&app, "vi").await;
        for (kind, target) in [("category", &child), ("brand", &brand), ("collection", &flash)] {
            point(&app, &menu, kind, target).await;
        }
        deliver(&app).await;
        let (links, cache) = shown(&app, "locale=vi").await;
        assert_eq!(links, ["/danh-muc/con", "/thuong-hieu/hang", "/bo-suu-tap/flash"]);
        let kept = cache.split("s-maxage=").nth(1).unwrap();
        let kept: String = kept.chars().take_while(char::is_ascii_digit).collect();
        assert!(kept.parse::<u32>().unwrap() < 20, "{cache}");
        ok(&app, "PATCH", &format!("/catalog/categories/{parent}"), json!({"visible": false}))
            .await;
        deliver(&app).await;
        assert_eq!(shown(&app, "locale=vi").await.0, ["/thuong-hieu/hang", "/bo-suu-tap/flash"]);
        ok(&app, "DELETE", &format!("/catalog/brands/{brand}"), Value::Null).await;
        deliver(&app).await;
        assert_eq!(shown(&app, "locale=vi").await.0, ["/bo-suu-tap/flash"]);
        app.clock().advance(Duration::from_secs(21));
        let (links, cache) = shown(&app, "locale=vi").await;
        assert!(links.is_empty(), "{links:?}");
        assert!(cache.contains("s-maxage=60"), "{cache}");
    })
    .await
    .unwrap();
}

/// Số câu của menu công khai không theo số mục.
#[tokio::test]
async fn so_cau_cua_menu() {
    TestDatabase::run(async |test| {
        let app = shop(test, "0").await;
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id()).as_uuid();
        set(&app, "content.sites", &json!({"a": {"org_id": root}}).to_string()).await;
        let header = menu(&app, "vi").await;
        let cost = async || {
            let mut costs = Vec::new();
            for query in ["locale=vi", "locale=vi&site=a"] {
                shown(&app, query).await;
                let (_, all) = app.statements(shown(&app, query)).await;
                costs.push(all.len());
            }
            costs
        };
        let link = json!({"label": "x", "url": "https://example.com/x"});
        ok(&app, "POST", &format!("/menus/{header}/items"), link).await;
        let add = async |n: usize| {
            let name = format!("Thu {n}");
            let target = product(&app, &name).await;
            point(&app, &header, "product", &target).await;
        };
        add(0).await;
        let more = async |n: usize| {
            let own = json!({"translations": both(&format!("Muc {n}"))});
            let target = id(&ok(&app, "POST", "/catalog/categories", own.clone()).await);
            point(&app, &header, "category", &target).await;
            let brand = json!({"name": format!("Hang {n}")});
            let target = id(&ok(&app, "POST", "/catalog/brands", brand).await);
            point(&app, &header, "brand", &target).await;
            let target = id(&ok(&app, "POST", "/catalog/collections", own).await);
            point(&app, &header, "collection", &target).await;
        };
        more(0).await;
        let few = cost().await;
        for n in 1..8 {
            add(n).await;
            more(n).await;
        }
        assert_eq!(cost().await, few);
    })
    .await
    .unwrap();
}

async fn schema(app: &TestApp) -> SchemaSnapshot {
    let own = |name: &str| name.starts_with("menus_") && name != "menus_migrations";
    autoxide_testkit::schema_snapshot_where(app.database(), own).await.unwrap()
}

/// m0006 lùi rồi nâng lại khi có dữ liệu: mục cũ nguyên, mục trỏ tới hàng thành mục rỗng không hiện.
#[tokio::test]
async fn m0006_lui_va_nang() {
    TestDatabase::run(async |test| {
        let app = shop(test, "0").await;
        let pan = product(&app, "Chao").await;
        let header = menu(&app, "vi").await;
        let link = json!({"label": "x", "url": "https://example.com/x"});
        ok(&app, "POST", &format!("/menus/{header}/items"), link).await;
        let item = point(&app, &header, "product", &pan).await;
        assert_eq!(shown(&app, "locale=vi").await.0, ["https://example.com/x", "/san-pham/chao"]);
        let before = schema(&app).await;
        // m0007 đứng sau nó nên lùi trước.
        assert!(down(&app).await);
        assert!(down(&app).await);
        assert_ne!(schema(&app).await, before);
        up(&app).await;
        assert_eq!(schema(&app).await, before);
        assert_eq!(shown(&app, "locale=vi").await.0, ["https://example.com/x"]);
        let again = json!({"catalog": {"kind": "product", "id": pan}});
        ok(&app, "PATCH", &format!("/menus/{header}/items/{item}"), again).await;
        assert_eq!(shown(&app, "locale=vi").await.0, ["https://example.com/x", "/san-pham/chao"]);
        while down(&app).await {}
        up(&app).await;
        assert_eq!(schema(&app).await, before);
    })
    .await
    .unwrap();
}

/// Danh mục vừa được xếp vào nhóm hàng mà luật cấm trưng bày: menu thôi dẫn tới nó ngay, không đợi bộ nhớ đệm hết hạn; xếp lại đúng nhóm thì hiện lại.
#[tokio::test]
async fn danh_muc_bi_cam_trung_bay_thi_roi_menu_ngay() {
    TestDatabase::run(async |test| {
        // Thuốc lá: website thôi trưng bày từ 24/12/2026.
        test.clock().set(Timestamp::from_utc(2027, 2, 1, 2, 0, 0).unwrap());
        let all: Vec<&str> = EDITOR.into_iter().chain(SHOP).collect();
        let app = TestApp::builder(test)
            .setting("APP_MENUS_PUBLIC_CACHE_SECONDS", "3600")
            .user("ada", ADA, &all)
            .module(content::module())
            .module(crate::module())
            .module(::catalog::module())
            .build()
            .await
            .unwrap();
        let shelf = json!({"translations": both("Kệ")});
        let shelf = id(&ok(&app, "POST", "/catalog/categories", shelf).await);
        let header = menu(&app, "vi").await;
        point(&app, &header, "category", &shelf).await;
        deliver(&app).await;
        let uri = format!("/catalog/categories/{shelf}/rule-groups");
        for (group, count) in [("label-other", 1), ("label-08", 0), ("label-other", 1)] {
            ok(&app, "PUT", &uri, json!({"groups": [group]})).await;
            deliver(&app).await;
            assert_eq!(shown(&app, "locale=vi").await.0.len(), count, "{group}");
        }
    })
    .await
    .unwrap();
}
