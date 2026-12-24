//! Sitemap: chỉ trang mở được và muốn được tìm thấy; chia tệp.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use content::api::{Content, SiteChoice};
use serde_json::json;

use super::setting;
use crate::addresses::Page;
use crate::config::{Shop, Shops};
use crate::images::ProductImages;
use crate::public::PublicService;
use crate::seo::sitemap::SitemapQuery;
use crate::tests::categories::category;
use crate::tests::{Tree, app, id, ok, on_sale, pan, public, simple};

async fn xml(app: &TestApp, query: &str) -> String {
    let uri = format!("/api/v1/catalog/public/sitemap.xml{query}");
    let answer = app.get(&uri).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.text()
}

/// Giá trị của mọi `<loc>`.
fn locs(xml: &str) -> Vec<String> {
    let parts = xml.split("<loc>").skip(1);
    parts.map(|part| part.split("</loc>").next().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn chi_trang_mo_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        assert_eq!(public(&app, "/sitemap.xml").await.1["code"], "catalog.public_site_url_missing");
        assert_eq!(
            setting(&app, "content.site_url", "https://example.com").await,
            StatusCode::OK
        );
        let kitchen = category(&app, "Bếp", None).await;
        category(&app, "Chảo", Some(&kitchen)).await;
        ok(&app, "POST", "/brands", Some(json!({"name": "Mộc"}))).await;
        on_sale(&app, "ada", pan()).await;
        ok(&app, "POST", "/products", Some(simple("Nháp", "N"))).await;
        let stopped = id(&on_sale(&app, "ada", simple("Ngừng", "NG")).await);
        ok(&app, "POST", &format!("/products/{stopped}/stop-selling"), None).await;
        let hidden = id(&on_sale(&app, "ada", simple("Kín", "K")).await);
        let elsewhere = id(&on_sale(&app, "ada", simple("Nơi khác", "NK")).await);
        let own = id(&on_sale(&app, "ada", simple("Của mình", "CM")).await);
        for (product, seo) in [
            (&hidden, json!({"noindex": true})),
            (&elsewhere, json!({"canonical_url": "/san-pham/chao-gang"})),
            (&own, json!({"canonical_url": "/san-pham/cua-minh"})),
        ] {
            ok(&app, "PUT", &format!("/products/{product}/seo/vi"), Some(seo)).await;
        }
        let all = xml(&app, "").await;
        let mut found = locs(&all);
        found.sort();
        assert_eq!(
            found,
            [
                "https://example.com/danh-muc/bep",
                "https://example.com/danh-muc/chao",
                "https://example.com/en/san-pham/cast-iron-pan",
                "https://example.com/en/thuong-hieu/moc",
                "https://example.com/san-pham/chao-gang",
                "https://example.com/san-pham/cua-minh",
                "https://example.com/thuong-hieu/moc",
            ]
        );
        assert!(all.contains("<lastmod>20"), "{all}");
        let link = "<xhtml:link rel=\"alternate\" hreflang=\"en\" href=\"https://example.com/en/san-pham/cast-iron-pan\"/>";
        assert_eq!(all.matches(link).count(), 2, "{all}");
        // Danh mục cha ẩn: con cũng không có.
        ok(&app, "PATCH", &format!("/categories/{kitchen}"), Some(json!({"visible": false}))).await;
        assert_eq!(locs(&xml(&app, "?kind=category").await), Vec::<String>::new());
        assert_eq!(locs(&xml(&app, "?kind=product&locale=en").await).len(), 1);
        assert_eq!(public(&app, "/sitemap.xml?x=1").await.0, StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Mọi mục có mặt đúng một lần trong các tệp con của index.
#[tokio::test]
async fn chia_tep() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let url = "https://example.com";
        assert_eq!(setting(&app, "content.site_url", url).await, StatusCode::OK);
        for number in 0..7 {
            let (name, sku) = (format!("Áo {number}"), format!("AO{number}"));
            on_sale(&app, "ada", simple(&name, &sku)).await;
        }
        category(&app, "Bếp", None).await;
        let content = app.api::<dyn Content>().unwrap();
        let service = PublicService::new(
            Shops::new(Shop::default(), None),
            content,
            ProductImages::default(),
        );
        let tenant = app.default_tenant();
        let get = async |query: &SitemapQuery, per_file: usize| {
            service.sitemap(&tenant, SiteChoice::Tenant, query, per_file).await.unwrap()
        };
        assert_eq!(locs(&get(&SitemapQuery::default(), 8).await).len(), 8, "vừa một tệp");
        let index = get(&SitemapQuery::default(), 4).await;
        assert!(index.contains("<sitemapindex"), "{index}");
        let files = locs(&index);
        assert_eq!(files.len(), 5, "7 sản phẩm chia khối 2, và một tệp danh mục: {files:?}");
        let mut pages = Vec::new();
        for file in files {
            let (base, query) = file.split_once('?').unwrap();
            assert_eq!(base, "https://example.com/catalog-sitemap.xml");
            let mut asked = SitemapQuery::default();
            for (name, value) in query.split("&amp;").filter_map(|pair| pair.split_once('=')) {
                match name {
                    "locale" => asked.locale = Some(value.to_owned()),
                    "kind" => asked.page = Page::parse(value),
                    "after" => asked.after = value.parse().ok(),
                    _ => asked.to = value.parse().ok(),
                }
            }
            let part = get(&asked, 4).await;
            assert!(part.contains("<urlset"), "tệp con không bao giờ là index");
            pages.extend(locs(&part));
        }
        pages.sort();
        assert_eq!(pages.len(), 8);
        pages.dedup();
        assert_eq!(pages.len(), 8);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn theo_website() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id());
        let tree = Tree::planned(root).plant(&app, None).await;
        let sites = json!({
            "a": {"org_id": tree.a.as_uuid(), "url": "https://a.example", "locales": ["vi"]},
            "b": {"org_id": tree.b.as_uuid()},
        });
        assert_eq!(setting(&app, "content.sites", &sites.to_string()).await, StatusCode::OK);
        let own = json!({"a": {"product_prefix": "/p"}});
        assert_eq!(setting(&app, "catalog.sites", &own.to_string()).await, StatusCode::OK);
        for (name, org) in [("Áo A", tree.a), ("Áo B", tree.b), ("Chung", tree.root)] {
            let mut body = simple(name, name.replace(' ', "-").replace('Á', "A").as_str());
            body["org_id"] = json!(org.as_uuid());
            on_sale(&app, "ada", body).await;
        }
        let mut found = locs(&xml(&app, "?site=a").await);
        found.sort();
        assert_eq!(found, ["https://a.example/p/ao-a", "https://a.example/p/chung"]);
        // Website chưa có địa chỉ, khách cũng chưa đặt.
        assert_eq!(public(&app, "/sitemap.xml?site=b").await.0, StatusCode::NOT_FOUND);
        assert_eq!(public(&app, "/sitemap.xml?site=a&locale=en").await.0, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Mốc của index là ID: danh mục nằm dưới danh mục ẩn không được nêu, và không để lại tệp con rỗng.
#[tokio::test]
async fn index_khong_neu_danh_muc_duoi_danh_muc_an() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        assert_eq!(setting(&app, "content.site_url", "https://example.com").await, StatusCode::OK);
        let mut open = vec![category(&app, "Bếp", None).await];
        let closed = category(&app, "Kho", None).await;
        let mut below = Vec::new();
        for number in 0..5 {
            below.push(category(&app, &format!("Mật {number}"), Some(&closed)).await);
        }
        for number in 0..4 {
            open.push(category(&app, &format!("Mở {number}"), None).await);
        }
        ok(&app, "PATCH", &format!("/categories/{closed}"), Some(json!({"visible": false}))).await;
        let content = app.api::<dyn Content>().unwrap();
        let service = PublicService::new(
            Shops::new(Shop::default(), None),
            content,
            ProductImages::default(),
        );
        let tenant = app.default_tenant();
        let query = SitemapQuery::default();
        let index = service.sitemap(&tenant, SiteChoice::Tenant, &query, 4).await.unwrap();
        assert!(index.contains("<sitemapindex"), "{index}");
        for id in below.iter().chain([&closed]) {
            assert!(!index.contains(id.as_str()), "{id}: {index}");
        }
        assert_eq!(locs(&index).len(), 3, "năm danh mục đang hiện, khối hai: {index}");
        // Vừa một tệp khi chỉ đếm thứ có trang.
        let whole = service.sitemap(&tenant, SiteChoice::Tenant, &query, 5).await.unwrap();
        assert_eq!(locs(&whole).len(), 5, "{whole}");
    })
    .await
    .unwrap();
}
