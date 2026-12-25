//! Nhiều website theo nút tổ chức (C16), phía website: `site=<khoá>` (cài đặt `content.sites`) cho thấy nội dung của
//! nút website và các nút trên, không thấy nhánh khác — danh sách, tìm kiếm, tra địa chỉ, chuyển hướng, chuyên mục /
//! tác giả, sitemap, feed, vị trí / banner (rơi về vị trí của nút trên). Không gửi `site`: cả khách như trước. Chạy
//! trên SQLite và PostgreSQL.

use autoxide_testkit::TestApp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use crate::org_tests::{Tree, app, call, entry, id, made, publish};

pub(crate) async fn set(app: &TestApp, name: &str, value: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let answer = app.put(&uri).token("boss").json(json!({"value": value})).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{name}: {}", answer.json());
}

/// `GET` công khai (không token): (mã, thân chữ).
pub(crate) async fn fetch(app: &TestApp, uri: &str) -> (StatusCode, String) {
    let answer = app.get(&format!("/api/v1/content/public{uri}")).send().await.unwrap();
    (answer.status_code(), answer.text())
}

pub(crate) async fn fetch_json(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let (status, body) = fetch(app, uri).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

async fn slugs(app: &TestApp, query: &str) -> Vec<String> {
    let (status, page) = fetch_json(app, &format!("/entries?locale=vi&order=asc{query}")).await;
    assert_eq!(status, StatusCode::OK, "{query}: {page}");
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["slug"].as_str().unwrap().to_owned())
        .collect()
}

/// Ba website: `a` (nút A, địa chỉ riêng), `a1` (nút A1, con của A), `b` (nút B). Bài ở gốc, A, A1, B.
pub(crate) async fn sites(app: &TestApp, tree: &Tree) {
    set(app, "content.site_url", "https://example.com").await;
    let sites = json!({
        "a": {"org_id": tree.a.as_uuid(), "url": "https://a.example.com", "name": "Website A"},
        "a1": {"org_id": tree.a1.as_uuid()},
        "b": {"org_id": tree.b.as_uuid()},
    });
    set(app, "content.sites", &sites.to_string()).await;
}

#[tokio::test]
async fn website_thay_nut_minh_va_nut_tren() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        sites(&app, &tree).await;
        let shared = id(&entry(&app, "boss", Some(tree.root), "post", "Chung", "chung").await);
        let of_a = id(&entry(&app, "north", Some(tree.a), "post", "Bài A", "bai-a").await);
        let of_a1 = id(&entry(&app, "north", Some(tree.a1), "post", "Bài A1", "bai-a1").await);
        let of_b = id(&entry(&app, "south", Some(tree.b), "post", "Bài Biển", "bai-b").await);
        // Chuyên mục, tác giả, chuyển hướng của B.
        let tag = |slug: &str| json!({"kind": "tag", "translations": [{"locale": "vi", "name": slug, "slug": slug}]});
        let tag_b = id(&made(&app, "/terms", "south", tag("the-b")).await);
        let author_b = id(&made(&app, "/authors", "south", json!({"name": "Tác giả B", "slug": "tac-gia-b"})).await);
        call(&app, "PUT", &format!("/entries/{of_b}/terms"), "south", Some(json!({"term_ids": [tag_b]}))).await;
        call(&app, "PUT", &format!("/entries/{of_b}/authors"), "south", Some(json!({"author_ids": [author_b]}))).await;
        made(&app, "/redirects", "south", json!({"from_path": "/cu-b", "to_url": "/bai-viet/bai-b"})).await;
        for (who, id) in [("boss", &shared), ("north", &of_a), ("north", &of_a1), ("south", &of_b)] {
            publish(&app, who, id).await;
        }

        // Danh sách: nút mình + nút trên; không `site` = cả khách.
        assert_eq!(slugs(&app, "").await, ["chung", "bai-a", "bai-a1", "bai-b"]);
        assert_eq!(slugs(&app, "&site=a").await, ["chung", "bai-a"]);
        assert_eq!(slugs(&app, "&site=a1").await, ["chung", "bai-a", "bai-a1"]);
        assert_eq!(slugs(&app, "&site=b").await, ["chung", "bai-b"]);
        assert_eq!(slugs(&app, "&site=a&q=bai%20bien").await, Vec::<String>::new(), "tìm không vượt nhánh");
        assert_eq!(slugs(&app, "&site=b&q=bai%20bien").await, ["bai-b"]);
        let (status, problem) = fetch_json(&app, "/entries?locale=vi&site=khong-co").await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::NOT_FOUND, Some("content.site_not_found")));
        let (status, problem) = fetch_json(&app, "/entries?locale=vi&site=Sai%20D%E1%BA%A1ng").await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::BAD_REQUEST, Some("content.site_invalid")));

        // Tra địa chỉ và chuyển hướng.
        let (status, _) = fetch_json(&app, "/resolve?locale=vi&path=/bai-viet/bai-b&site=a").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "bài của B không lộ trên website A");
        let (status, found) = fetch_json(&app, "/resolve?locale=vi&path=/bai-viet/bai-b&site=b").await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["data"]["entry"]["tags"][0]["slug"], "the-b");
        let (status, _) = fetch_json(&app, "/resolve?locale=vi&path=/cu-b&site=a").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "chuyển hướng của B");
        let (status, moved) = fetch_json(&app, "/resolve?locale=vi&path=/cu-b&site=b").await;
        assert_eq!((status, moved["data"]["result"].as_str()), (StatusCode::OK, Some("redirect")));
        let (status, _) = fetch_json(&app, "/resolve?locale=vi&path=/bai-viet/chung&site=a1").await;
        assert_eq!(status, StatusCode::OK, "bài ở gốc hiện ở mọi website");

        // Trang chuyên mục / tác giả của B.
        assert_eq!(fetch(&app, "/terms/tag/the-b?locale=vi&site=a").await.0, StatusCode::NOT_FOUND);
        assert_eq!(fetch(&app, "/terms/tag/the-b?locale=vi&site=b").await.0, StatusCode::OK);
        assert_eq!(fetch(&app, "/authors/tac-gia-b?locale=vi&site=a").await.0, StatusCode::NOT_FOUND);
        assert_eq!(fetch(&app, "/authors/tac-gia-b?locale=vi&site=b").await.0, StatusCode::OK);

        // Sitemap / feed: địa chỉ riêng của website, chỉ bài website thấy.
        let (status, sitemap) = fetch(&app, "/sitemap.xml?site=a").await;
        assert_eq!(status, StatusCode::OK, "{sitemap}");
        assert!(sitemap.contains("https://a.example.com/bai-viet/bai-a"), "{sitemap}");
        assert!(sitemap.contains("https://a.example.com/bai-viet/chung"), "{sitemap}");
        assert!(!sitemap.contains("bai-b") && !sitemap.contains("bai-a1"), "{sitemap}");
        let (_, sitemap) = fetch(&app, "/sitemap.xml?site=b").await;
        assert!(sitemap.contains("https://example.com/bai-viet/bai-b") && !sitemap.contains("bai-a"), "{sitemap}");
        let (status, feed) = fetch(&app, "/feed.xml?locale=vi&site=a").await;
        assert_eq!(status, StatusCode::OK, "{feed}");
        assert!(feed.contains("Website A") && feed.contains("site=a&amp;locale=vi"), "{feed}");
        assert!(feed.contains("bai-a") && !feed.contains("bai-b"), "{feed}");

        // Cache: mỗi website một địa chỉ (tham số `site` nằm trong URL), nội dung khác nên ETag khác.
        let etag = async |query: &str| {
            let answer =
                app.get(&format!("/api/v1/content/public/entries?locale=vi{query}")).send().await.unwrap();
            answer.header("etag").to_owned()
        };
        assert_ne!(etag("&site=a").await, etag("&site=b").await);
        assert_ne!(etag("&site=a").await, etag("").await);
    })
    .await
    .unwrap();
}

/// Vị trí hiển thị theo website: vị trí của nút mình, không có thì của nút trên gần nhất; không `site`: của gốc.
#[tokio::test]
async fn vi_tri_roi_ve_nut_tren_gan_nhat() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        sites(&app, &tree).await;
        made(
            &app,
            "/placements",
            "boss",
            json!({"key": "home.hero", "name": "Chung", "org_id": tree.root.as_uuid()}),
        )
        .await;
        made(&app, "/placements/home.hero/banners", "boss", json!({"title": "Banner chung"})).await;
        made(&app, "/placements", "north", json!({"key": "home.hero", "name": "Riêng A"})).await;
        let a = tree.a.as_uuid();
        made(
            &app,
            &format!("/placements/home.hero/banners?org_id={a}"),
            "north",
            json!({"title": "Banner A"}),
        )
        .await;
        let title = async |query: &str| {
            let (status, showing) =
                fetch_json(&app, &format!("/placements/home.hero?locale=vi{query}")).await;
            assert_eq!(status, StatusCode::OK, "{query}: {showing}");
            showing["data"]["banners"][0]["title"].as_str().unwrap().to_owned()
        };
        assert_eq!(title("").await, "Banner chung");
        assert_eq!(title("&site=a").await, "Banner A");
        assert_eq!(title("&site=a1").await, "Banner A", "A1 không có: của A (nút trên gần nhất)");
        assert_eq!(
            title("&site=b").await,
            "Banner chung",
            "B không có: của gốc, không bao giờ của A"
        );
        // Người nhánh B không sửa được vị trí của A (404 như không có).
        let (status, _) = call(
            &app,
            "PUT",
            &format!("/placements/home.hero?org_id={a}"),
            "south",
            Some(json!({"name": "x"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}
