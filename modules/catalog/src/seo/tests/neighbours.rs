//! Địa chỉ của `catalog` và của `content` trên cùng website không đụng nhau: chặn ở cả hai phía, và hai lệnh cùng lúc (hay một cài đặt có từ
//! trước khi module kiểm lúc lưu) thì trang đang đăng thắng, hàng dùng tiền tố khác.

use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::{at, at_site, deliver, setting, stored};
use crate::tests::{ALL, Tree, ok, on_sale, refused, simple};

async fn app(test: &TestDatabase) -> TestApp {
    let content = ["content.read", "content.write", "content.publish", "kernel.settings.manage"];
    let ada: Vec<&str> = ALL.iter().copied().chain(content).collect();
    TestApp::builder(test)
        .user("ada", 0xada, &ada)
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Gọi `/api/v1/content<uri>`: mã HTTP, mã lỗi (`""` khi được), `data`.
async fn content(app: &TestApp, method: &str, uri: &str, body: Value) -> (u16, String, Value) {
    let method = Method::from_name(method).unwrap();
    let request = app.request(method, &format!("/api/v1/content{uri}")).token("ada");
    let answer = request.header("if-match", "*").json(body).send().await.unwrap();
    let body = answer.json();
    let code = body["code"].as_str().unwrap_or_default().to_owned();
    (answer.status_code().as_u16(), code, body["data"].clone())
}

fn page(slug: &str) -> Value {
    json!({"kind": "page", "locale": "vi", "title": slug, "slug": slug})
}

/// Tạo trang nháp ở `/<slug>`, trả ID.
async fn draft(app: &TestApp, body: Value) -> String {
    let (status, code, data) = content(app, "POST", "/entries", body).await;
    assert_eq!(status, 201, "{code}");
    data["id"].as_str().unwrap().to_owned()
}

async fn publish(app: &TestApp, id: &str) -> (u16, String) {
    let (status, code, _) =
        content(app, "POST", &format!("/entries/{id}/publish"), json!({})).await;
    (status, code)
}

async fn prefix(app: &TestApp, website: usize) -> (String, Vec<String>) {
    let list = ok(app, "GET", "/addresses", None).await;
    let website = &list["websites"][website];
    let problems = website["problems"].as_array().unwrap().iter();
    let problems = problems.map(|one| one["code"].as_str().unwrap().to_owned()).collect();
    (website["product_prefix"].as_str().unwrap().to_owned(), problems)
}

#[tokio::test]
async fn trang_khong_vao_duoc_tien_to_cua_hang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for slug in ["san-pham", "danh-muc", "thuong-hieu", "bo-suu-tap"] {
            let (status, code, _) = content(&app, "POST", "/entries", page(slug)).await;
            assert_eq!((status, code.as_str()), (422, "content.path_in_module"), "{slug}");
        }
        // Slug tự sinh thì tránh ra.
        let auto = json!({"kind": "page", "locale": "vi", "title": "Sản phẩm"});
        let (_, _, auto) = content(&app, "POST", "/entries", auto).await;
        assert_eq!(auto["slug"], "san-pham-2");
        // Đổi slug sau khi tạo; dưới một trang cha; và tiền tố hai đoạn.
        let shop = draft(&app, page("shop")).await;
        let uri = format!("/entries/{shop}");
        let (status, code, _) = content(&app, "PATCH", &uri, json!({"slug": "danh-muc"})).await;
        assert_eq!((status, code.as_str()), (422, "content.path_in_module"));
        assert_eq!(setting(&app, "catalog.product_prefix", "/shop/hang").await, StatusCode::OK);
        let mut child = page("hang");
        child["parent_id"] = json!(shop);
        let (status, code, _) = content(&app, "POST", "/entries", child).await;
        assert_eq!((status, code.as_str()), (422, "content.path_in_module"));
        // Mã ngôn ngữ của một bên cũng là chỗ của bên kia.
        assert_eq!(setting(&app, "catalog.locales", "vi,en,de").await, StatusCode::OK);
        let (status, code, _) = content(&app, "POST", "/entries", page("de")).await;
        assert_eq!((status, code.as_str()), (422, "content.slug_is_locale"));
        assert_eq!(setting(&app, "content.locales", "vi,en,th").await, StatusCode::OK);
        let thai = json!({"brand_prefix": "/th"});
        refused(&app, "POST", "/addresses/check", Some(thai), (422, "catalog.prefix_is_locale"))
            .await;
        // Tiền tố cũ thả ra thì trang dùng được.
        draft(&app, page("san-pham")).await;
        // Bài viết ở dưới `/bai-viet` không liên quan.
        draft(&app, json!({"kind": "post", "locale": "vi", "title": "Hàng", "slug": "danh-muc"}))
            .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thu_tien_to_thi_noi_ro_cho_dung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id());
        let tree = Tree::planned(root).plant(&app, None).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid(), "post_prefix": "/tin"}});
        assert_eq!(setting(&app, "content.sites", &sites.to_string()).await, StatusCode::OK);
        // `content` không lấy được chỗ của hàng, kể cả trên hay dưới nó.
        for wanted in [
            json!({"post_prefix": "/san-pham"}),
            json!({"category_prefix": "/danh-muc/bai"}),
            json!({"site": "a", "tag_prefix": "/thuong-hieu"}),
        ] {
            let (status, code, _) = content(&app, "POST", "/addresses/check", wanted).await;
            assert_eq!((status, code.as_str()), (422, "content.prefix_in_module"));
        }
        // `catalog` không lấy được chỗ của trang (cả nháp), của bài viết, kể cả ở một website dùng theo cài đặt chung.
        draft(&app, page("shop")).await;
        for (wanted, status, code) in [
            (json!({"product_prefix": "/shop"}), 409, "catalog.prefix_is_page"),
            (json!({"site": "a", "product_prefix": "/shop"}), 409, "catalog.prefix_is_page"),
            (json!({"product_prefix": "/the/hang"}), 422, "catalog.prefix_in_content"),
            (json!({"product_prefix": "/tin"}), 422, "catalog.prefix_in_content"),
        ] {
            refused(&app, "POST", "/addresses/check", Some(wanted), (status, code)).await;
        }
        // Lưu thật thì trang nháp không cản: nó không đăng được ở đó nữa, và chỗ sai hiện ở `GET /addresses`.
        assert_eq!(setting(&app, "catalog.product_prefix", "/shop").await, StatusCode::OK);
        assert_eq!(prefix(&app, 0).await, ("/shop".into(), vec!["catalog.prefix_is_page".into()]));
    })
    .await
    .unwrap();
}

/// Kết cục xấu nhất của hai lệnh cùng lúc: cả trang lẫn cài đặt đều đã ghi. Trang thắng, hàng dùng tiền tố khác, không hai thứ nào chung chỗ;
/// trang đi thì tiền tố có hiệu lực, địa chỉ tạm chuyển hướng.
#[tokio::test]
async fn trang_dang_dang_thang_cai_dat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id());
        let tree = Tree::planned(root).plant(&app, None).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid()}});
        assert_eq!(setting(&app, "content.sites", &sites.to_string()).await, StatusCode::OK);
        on_sale(&app, "ada", simple("Áo", "AO")).await;
        let shop = draft(&app, page("shop")).await;
        assert_eq!(publish(&app, &shop).await.0, 200);
        assert_eq!(setting(&app, "catalog.product_prefix", "/shop").await, StatusCode::CONFLICT);
        stored(&app, "catalog.product_prefix", Some("/shop")).await;
        assert_eq!(at(&app, "/san-pham/ao").await, "product");
        assert_eq!(at(&app, "/shop/ao").await, "404");
        assert_eq!(
            prefix(&app, 0).await,
            ("/san-pham".into(), vec!["catalog.prefix_is_page".into()])
        );
        // Đăng lại trang đang ở đó vẫn được (nó thắng).
        assert_eq!(publish(&app, &shop).await.0, 200);
        // `content` không lưu được tiền tố của hàng; đã có sẵn thì hàng nhường, kể cả tiền tố của chương trình.
        let taken = setting(&app, "content.post_prefix", "/san-pham").await;
        assert_eq!(taken, StatusCode::UNPROCESSABLE_ENTITY);
        stored(&app, "content.post_prefix", Some("/san-pham")).await;
        assert_eq!(at(&app, "/san-pham-2/ao").await, "product");
        assert_eq!(at(&app, "/san-pham/ao").await, "404");
        deliver(&app).await;
        let uri = format!("/entries/{shop}/unpublish");
        assert_eq!(content(&app, "POST", &uri, json!({})).await.0, 200);
        assert_eq!(at(&app, "/shop/ao").await, "product");
        assert_eq!(at(&app, "/san-pham-2/ao").await, "301 /shop/ao");
        // Giờ thì trang không trở lại đó được.
        assert_eq!(publish(&app, &shop).await, (422, "content.path_in_module".to_owned()));

        // Trang của chi nhánh A đẩy tiền tố ở website A và ở chỗ hiện cả khách (`content` cũng hiện trang đó ở đấy), không ở website B.
        assert_eq!(setting(&app, "catalog.product_prefix", "/x").await, StatusCode::OK);
        let mut own = page("moi");
        own["org_id"] = json!(tree.a.as_uuid());
        let own = draft(&app, own).await;
        assert_eq!(publish(&app, &own).await.0, 200);
        assert_eq!(setting(&app, "catalog.product_prefix", "/moi").await, StatusCode::CONFLICT);
        stored(&app, "catalog.product_prefix", Some("/moi")).await;
        assert_eq!(at_site(&app, "/moi/ao", "&site=a").await, "404");
        assert_eq!(at_site(&app, "/san-pham-2/ao", "&site=a").await, "product");
        assert_eq!(at_site(&app, "/moi/ao", "&site=b").await, "product");
        assert_eq!(at(&app, "/moi/ao").await, "404");
        assert_eq!(at(&app, "/san-pham-2/ao").await, "product");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dang_trang_va_doi_tien_to_cung_luc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        on_sale(&app, "ada", simple("Áo", "AO")).await;
        for round in 0..6 {
            let slug = format!("cho-{round}");
            let id = draft(&app, page(&slug)).await;
            let wanted = format!("/{slug}");
            let (published, saved) =
                tokio::join!(publish(&app, &id), setting(&app, "catalog.product_prefix", &wanted));
            let resolve = format!("/api/v1/content/public/resolve?locale=vi&path={wanted}");
            let page = app.get(&resolve).send().await.unwrap().status_code();
            let product = at(&app, &format!("{wanted}/ao")).await;
            // Đúng một bên ở đó.
            match published.0 {
                // Trang xong trước thì cài đặt bị từ chối; cùng lúc thì cả hai đã ghi mà trang thắng.
                200 => {
                    assert!([StatusCode::OK, StatusCode::CONFLICT].contains(&saved), "{saved}");
                    assert_eq!((page, product.as_str()), (StatusCode::OK, "404"));
                }
                _ => {
                    assert_eq!(saved, StatusCode::OK);
                    assert_eq!(published, (422, "content.path_in_module".to_owned()));
                    assert_eq!((page, product.as_str()), (StatusCode::NOT_FOUND, "product"));
                }
            }
        }
    })
    .await
    .unwrap();
}
