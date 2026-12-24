//! Trang công khai: thứ tự, phân trang, khung giờ, địa chỉ.

use super::*;
use crate::tests::{on_sale, public, refused, simple};

/// Địa chỉ `path` dẫn tới đâu: `collection`, `301 <href>`, hay mã HTTP.
async fn at(app: &TestApp, path: &str) -> String {
    let (status, body) = public(app, &format!("/resolve?path={path}")).await;
    match body["data"]["result"].as_str() {
        Some("redirect") => format!("301 {}", body["data"]["redirect"]["href"].as_str().unwrap()),
        Some(kind) => kind.to_owned(),
        None => status.as_u16().to_string(),
    }
}

async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
}

/// Đi hết các trang của `uri`, mỗi trang `limit`; trả tên theo thứ tự và số trang.
pub(super) async fn walk(app: &TestApp, uri: &str, limit: usize) -> (Vec<String>, usize) {
    let (mut names, mut pages, mut cursor) = (Vec::new(), 0, String::new());
    loop {
        let (status, body) = public(app, &format!("{uri}&limit={limit}{cursor}")).await;
        assert!(status.is_success(), "{body}");
        let data = body["data"].as_array().unwrap();
        assert!(data.len() <= limit);
        names.extend(data.iter().map(|one| one["name"].as_str().unwrap().to_owned()));
        pages += 1;
        assert!(pages < 100, "con trỏ chạy vòng");
        match body["pagination"]["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => return (names, pages),
        }
    }
}

#[tokio::test]
async fn chon_tay_giu_thu_tu_qua_cac_trang() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        let mut ids = Vec::new();
        for number in 0..7 {
            let made =
                on_sale(&app, "ada", simple(&format!("H{number}"), &format!("H{number}"))).await;
            ids.push(made["id"].clone());
        }
        let order = [3, 0, 6, 1, 5, 2, 4];
        let chosen: Vec<&Value> = order.iter().map(|at| &ids[*at]).collect();
        made(&app, "Hè", json!({"product_ids": chosen})).await;
        ok(&app, "POST", &format!("/products/{}/stop-selling", ids[1].as_str().unwrap()), None)
            .await;
        let expected = ["H3", "H0", "H6", "H5", "H2", "H4"];
        let list = "/collections/he/products?locale=vi";
        for limit in [1, 4, 50] {
            assert_eq!(walk(&app, list, limit).await.0, expected, "{limit}");
        }
        let mut reversed = expected.to_vec();
        reversed.reverse();
        assert_eq!(walk(&app, &format!("{list}&order=asc"), 4).await.0, reversed);
        let (status, _) = public(&app, &format!("{list}&count=true")).await;
        assert_eq!(status.as_u16(), 422);
        // Số câu truy vấn không theo số sản phẩm của trang.
        let count = async |limit: usize| {
            let uri = format!("/api/v1/catalog/public{list}&limit={limit}");
            app.statements(app.get(&uri).send()).await.1.len()
        };
        assert_eq!(count(1).await, count(6).await);
    })
    .await
    .unwrap();
}

/// Bộ chỉ hiện trong khung giờ của nó, đúng lúc mà không nhờ job; CDN không giữ quá lúc đó.
#[tokio::test]
async fn khung_gio() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        let pan = on_sale(&app, "ada", simple("Chảo", "C")).await;
        let window = json!({"product_ids": [pan["id"]], "starts_at": day(2).to_json_string(), "ends_at": day(3).to_json_string()});
        made(&app, "Tết", window).await;
        made(&app, "Mãi", json!({"sort_order": 1})).await;
        let hidden = made(&app, "Ẩn", json!({"visible": false})).await;
        let listed = async || public_names(&app, "/collections?locale=vi").await;
        let status = async |path: &str| public(&app, path).await.0.as_u16();
        let (page, products) = ("/collections/tet?locale=vi", "/collections/tet/products?locale=vi");
        // Thời gian CDN được giữ, giây.
        let kept = async |path: &str| -> i64 {
            let answer = app.get(&format!("/api/v1/catalog/public{path}")).send().await.unwrap();
            let header = answer.header("cache-control").to_owned();
            let (_, part) = header.split_once("s-maxage=").unwrap_or_else(|| panic!("{header}"));
            part.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
        };
        for (now, live) in [(day(1), false), (day(2), true), (day(3), false)] {
            app.clock().set(now);
            assert_eq!(listed().await, if live { vec!["Tết", "Mãi"] } else { vec!["Mãi"] });
            let expected = if live { 200 } else { 404 };
            assert_eq!((status(page).await, status(products).await), (expected, expected));
            assert_eq!(at(&app, "/bo-suu-tap/tet").await, if live { "collection" } else { "404" });
        }
        let second = autoxide_kernel::time::Duration::from_secs(7);
        app.clock().set(day(2) - second);
        assert!(kept("/collections?locale=vi").await <= 7);
        app.clock().set(day(3) - second);
        for path in ["/collections?locale=vi", page, products] {
            assert!(kept(path).await <= 7, "{path}");
        }
        assert_eq!(status("/collections/an?locale=vi").await, 404);
        ok(&app, "PATCH", &uri(&hidden), Some(json!({"visible": true}))).await;
        assert_eq!(status("/collections/an?locale=vi").await, 200);
        assert_eq!(status("/collections/an?locale=en").await, 404, "chưa có chữ ở ngôn ngữ đó");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dia_chi_cu_va_sitemap() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        setting(&app, "content.site_url", "https://example.com").await;
        let both = json!({"translations": [{"locale": "vi", "name": "Hè"}, {"locale": "en", "name": "Summer"}]});
        let set = made(&app, "Hè", both).await;
        let later = made(&app, "Thu", json!({"starts_at": day(9).to_json_string()})).await;
        let (_, page) = public(&app, "/collections/summer?locale=en").await;
        assert_eq!(page["data"]["collection"]["href"], "/en/bo-suu-tap/summer");
        assert_eq!(page["data"]["translations"], json!([{"locale": "vi", "path": "/bo-suu-tap/he", "href": "/bo-suu-tap/he"}]));
        let slug = |slug: &str| Some(json!({"translations": [{"locale": "vi", "name": "Hè", "slug": slug}]}));
        ok(&app, "PATCH", &uri(&set), slug("mua-he")).await;
        ok(&app, "PATCH", &uri(&later), slug("mua-thu")).await;
        assert_eq!(at(&app, "/bo-suu-tap/mua-he").await, "collection");
        assert_eq!(at(&app, "/bo-suu-tap/he").await, "301 /bo-suu-tap/mua-he");
        assert_eq!(at(&app, "/en/bo-suu-tap/summer").await, "collection");
        // Bộ chưa tới giờ hiện: không địa chỉ nào nói ra tên của nó.
        for quiet in ["/bo-suu-tap/thu", "/bo-suu-tap/mua-thu"] {
            assert_eq!(at(&app, quiet).await, "404", "{quiet}");
        }
        deliver(&app).await;
        setting(&app, "catalog.collection_prefix", "/bst").await;
        assert_eq!(at(&app, "/bo-suu-tap/he").await, "301 /bst/mua-he");
        let clash = json!({"collection_prefix": "/san-pham"});
        refused(&app, "POST", "/addresses/check", Some(clash), (422, "catalog.prefix_duplicate")).await;

        let hidden = json!({"translations": [{"locale": "vi", "name": "Kín", "noindex": true}]});
        made(&app, "Kín", hidden).await;
        let xml = app.get("/api/v1/catalog/public/sitemap.xml?kind=collection").send().await.unwrap().text();
        let locs: Vec<&str> = xml.split("<loc>").skip(1).map(|part| part.split("</loc>").next().unwrap()).collect();
        assert_eq!(locs, ["https://example.com/bst/mua-he", "https://example.com/en/bst/summer"], "{xml}");

        ok(&app, "DELETE", &uri(&set), None).await;
        ok(&app, "DELETE", &uri(&later), None).await;
        assert_eq!(at(&app, "/bst/mua-he").await, "410");
        assert_eq!(at(&app, "/bst/mua-thu").await, "404", "chưa từng hiện thì không nói là đã gỡ");
    })
    .await
    .unwrap();
}
