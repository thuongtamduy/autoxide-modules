//! Test `canonical_url` trỏ chính mục đi theo địa chỉ của mục (`canonical.rs`): đổi slug, chuyển trang, đổi slug trang cha,
//! nhiều website, ngôn ngữ, khôi phục phiên bản; canonical trỏ nơi khác không đổi. Chạy trên SQLite và PostgreSQL.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::org_tests::{self, call, id, made};
use crate::public_tests::{PUBLISHER, act, entry, patch, published, put, send};

const SITE: &str = "https://example.com";

async fn app(test: &TestDatabase) -> TestApp {
    let mut permissions = PUBLISHER.to_vec();
    permissions.push("kernel.settings.manage");
    let app = TestApp::builder(test)
        .user("ada", 0xada, &permissions)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    set(&app, "ada", "content.site_url", SITE).await;
    app
}

async fn set(app: &TestApp, token: &str, name: &str, value: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let answer = app.put(&uri).token(token).json(json!({"value": value})).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{name}: {}", answer.json());
}

/// Đặt canonical nháp của mục, trả giá trị đã lưu.
async fn canonical(app: &TestApp, id: &str, url: &str) {
    put(app, &format!("/api/v1/content/entries/{id}/seo"), json!({"canonical_url": url})).await;
}

/// (canonical bản nháp, canonical bản đã đăng).
async fn stored(app: &TestApp, id: &str) -> (Value, Value) {
    let uri = format!("/api/v1/content/entries/{id}/seo");
    let data = app.get(&uri).token("ada").send().await.unwrap().json()["data"].clone();
    (data["draft"]["canonical_url"].clone(), data["published"]["canonical_url"].clone())
}

async fn sitemap(app: &TestApp, query: &str) -> String {
    let uri = format!("/api/v1/content/public/sitemap.xml{query}");
    app.get(&uri).send().await.unwrap().text()
}

async fn move_to(app: &TestApp, id: &str, parent: Option<&str>) {
    let uri = format!("/api/v1/content/entries/{id}/move");
    let request = app.post(&uri).token("ada").header("if-match", "*");
    let answer = request.json(json!({"parent_id": parent})).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
}

/// Bài viết đổi slug rồi đăng lại: canonical tuyệt đối hay dạng đường dẫn đều theo, bài còn trong sitemap. Canonical
/// trỏ nơi khác — kể cả cùng đường dẫn ở tên miền khác, cùng địa chỉ có query — giữ nguyên.
#[tokio::test]
async fn bai_viet_doi_slug() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for (slug, given, expected) in [
            ("a", "https://example.com/bai-viet/a", "https://example.com/bai-viet/a-moi"),
            ("b", "/bai-viet/b/", "/bai-viet/b-moi"),
            ("c", "https://other.example.com/bai-viet/c", "https://other.example.com/bai-viet/c"),
            ("d", "/bai-viet/d?trang=2", "/bai-viet/d?trang=2"),
            ("e", "/bai-viet/a", "/bai-viet/a"),
            ("f", "/f", "/f"),
        ] {
            let post = published(&app, "post", "vi", slug, slug).await;
            canonical(&app, &post, given).await;
            act(&app, &post, "publish").await;
            patch(&app, &post, json!({"slug": format!("{slug}-moi")})).await;
            // Bản đã đăng chưa đổi địa chỉ nên canonical của nó cũng chưa.
            let given = given.trim_end_matches(['/']);
            let (_, live) = stored(&app, &post).await;
            assert_eq!(live.as_str().unwrap().trim_end_matches(['/']), given, "{slug}");
            act(&app, &post, "publish").await;
            assert_eq!(stored(&app, &post).await, (json!(expected), json!(expected)), "{slug}");
        }
        let xml = sitemap(&app, "").await;
        assert!(xml.contains("<loc>https://example.com/bai-viet/a-moi</loc>"), "{xml}");
        assert!(xml.contains("<loc>https://example.com/bai-viet/b-moi</loc>"), "{xml}");
        assert_eq!(xml.matches("<url>").count(), 2, "{xml}");
    })
    .await
    .unwrap();
}

/// Bài chưa đăng bao giờ: canonical theo địa chỉ nháp, đăng lần đầu là đúng ngay.
#[tokio::test]
async fn nhap_doi_slug_truoc_lan_dang_dau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = entry(&app, "post", "vi", "Nháp", "nhap").await;
        canonical(&app, &post, "/bai-viet/nhap").await;
        patch(&app, &post, json!({"slug": "chinh-thuc"})).await;
        act(&app, &post, "publish").await;
        assert_eq!(
            stored(&app, &post).await,
            (json!("/bai-viet/chinh-thuc"), json!("/bai-viet/chinh-thuc"))
        );
        assert!(sitemap(&app, "").await.contains("/bai-viet/chinh-thuc</loc>"));
    })
    .await
    .unwrap();
}

/// Trang con theo trang cha: đổi slug trang cha, chuyển trang cha; bản dịch có tiền tố ngôn ngữ.
#[tokio::test]
async fn trang_con_theo_trang_cha() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let under = async |locale: &str, slug: &str, parent: &str| {
            let body = json!({"kind": "page", "locale": locale, "title": slug, "slug": slug,
                "parent_id": parent});
            let (status, made) = send(&app, "/api/v1/content/entries", body).await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
            made["data"]["id"].as_str().unwrap().to_owned()
        };
        let top = published(&app, "page", "vi", "Cha", "cha").await;
        let child = under("vi", "con", &top).await;
        let draft = under("vi", "nhap", &top).await;
        canonical(&app, &child, "https://example.com/cha/con").await;
        canonical(&app, &draft, "/cha/nhap").await;
        act(&app, &child, "publish").await;

        patch(&app, &top, json!({"slug": "cha-2"})).await;
        // Mới đổi bản nháp: người đọc vẫn ở địa chỉ cũ.
        let (_, live) = stored(&app, &child).await;
        assert_eq!(live, "https://example.com/cha/con");
        act(&app, &top, "publish").await;
        let expected = json!("https://example.com/cha-2/con");
        assert_eq!(stored(&app, &child).await, (expected.clone(), expected));
        assert_eq!(stored(&app, &draft).await.0, "/cha-2/nhap");

        let other = published(&app, "page", "vi", "Khác", "khac").await;
        move_to(&app, &top, Some(&other)).await;
        let expected = json!("https://example.com/khac/cha-2/con");
        assert_eq!(stored(&app, &child).await, (expected.clone(), expected));
        assert_eq!(stored(&app, &draft).await.0, "/khac/cha-2/nhap");
        assert!(sitemap(&app, "").await.contains("/khac/cha-2/con</loc>"));

        // Tiếng Anh: địa chỉ có `/en`; đường dẫn không có tiền tố là trang tiếng Việt, không phải nó.
        let top = published(&app, "page", "en", "Parent", "parent").await;
        let own = under("en", "own", &top).await;
        let vi = under("en", "to-vi", &top).await;
        canonical(&app, &own, "/en/parent/own").await;
        canonical(&app, &vi, "/parent/to-vi").await;
        act(&app, &own, "publish").await;
        act(&app, &vi, "publish").await;
        patch(&app, &top, json!({"slug": "parent-2"})).await;
        act(&app, &top, "publish").await;
        assert_eq!(stored(&app, &own).await.1, "/en/parent-2/own");
        assert_eq!(stored(&app, &vi).await.1, "/parent/to-vi");
    })
    .await
    .unwrap();
}

/// Khôi phục bản lưu có canonical là địa chỉ cũ của chính mục (đang chuyển hướng về nó): thành địa chỉ hiện tại. Địa
/// chỉ cũ mà mục khác đã dùng lại thì là trỏ sang mục đó, không đổi.
#[tokio::test]
async fn dia_chi_cu_cua_chinh_muc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = published(&app, "post", "vi", "Một", "mot").await;
        canonical(&app, &post, "/bai-viet/mot").await;
        let uri = format!("/api/v1/content/entries/{post}/revisions");
        let request = app.post(&uri).token("ada").send().await.unwrap();
        assert_eq!(request.status_code(), StatusCode::CREATED, "{}", request.json());
        let revision = request.json()["data"]["id"].as_str().unwrap().to_owned();
        patch(&app, &post, json!({"slug": "hai"})).await;
        act(&app, &post, "publish").await;
        // Người khác đặt lại địa chỉ cũ bằng tay: cũng thành địa chỉ hiện tại.
        canonical(&app, &post, "https://example.com/bai-viet/mot").await;
        assert_eq!(stored(&app, &post).await.0, "https://example.com/bai-viet/hai");

        let restore = format!("{uri}/{revision}/restore");
        let answer = app.post(&restore).token("ada").header("if-match", "*").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        act(&app, &post, "publish").await;
        // Bản lưu đưa slug `mot` về, nên địa chỉ hiện tại lại là `/bai-viet/mot`.
        assert_eq!(stored(&app, &post).await, (json!("/bai-viet/mot"), json!("/bai-viet/mot")));
        assert!(sitemap(&app, "").await.contains("/bai-viet/mot</loc>"));

        patch(&app, &post, json!({"slug": "ba"})).await;
        act(&app, &post, "publish").await;
        published(&app, "post", "vi", "Mới", "mot").await;
        canonical(&app, &post, "/bai-viet/mot").await;
        assert_eq!(stored(&app, &post).await.0, "/bai-viet/mot");
    })
    .await
    .unwrap();
}

/// Nhiều website: canonical là địa chỉ của mục trên một website thấy được nó thì theo; trên website không thấy nó (tên
/// miền của nhánh khác) thì không phải địa chỉ của nó.
#[tokio::test]
async fn nhieu_website() {
    TestDatabase::run(async |test| {
        let (app, tree) = org_tests::app(test).await;
        set(&app, "boss", "content.site_url", SITE).await;
        let sites = json!({
            "a": {"org_id": tree.a.as_uuid(), "url": "https://a.example.com/vn"},
            "b": {"org_id": tree.b.as_uuid(), "url": "https://b.example.com"},
        });
        set(&app, "boss", "content.sites", &sites.to_string()).await;
        for (org, slug, given, expected) in [
            (
                tree.a,
                "x",
                "https://a.example.com/vn/bai-viet/x",
                "https://a.example.com/vn/bai-viet/x-2",
            ),
            (tree.a, "y", "https://b.example.com/bai-viet/y", "https://b.example.com/bai-viet/y"),
            (
                tree.root,
                "z",
                "https://b.example.com/bai-viet/z",
                "https://b.example.com/bai-viet/z-2",
            ),
            (tree.a, "t", "https://example.com/bai-viet/t", "https://example.com/bai-viet/t-2"),
        ] {
            let post = id(&org_tests::entry(&app, "boss", Some(org), "post", slug, slug).await);
            let seo = format!("/entries/{post}/seo");
            let body = json!({"canonical_url": given});
            assert_eq!(call(&app, "PUT", &seo, "boss", Some(body)).await.0, StatusCode::OK);
            made(&app, &format!("/entries/{post}/publish"), "boss", json!({})).await;
            let slug = json!({"slug": format!("{slug}-2")});
            let (status, answer) =
                call(&app, "PATCH", &format!("/entries/{post}"), "boss", Some(slug)).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            made(&app, &format!("/entries/{post}/publish"), "boss", json!({})).await;
            let (_, seo) = call(&app, "GET", &seo, "boss", None).await;
            assert_eq!(seo["data"]["published"]["canonical_url"], expected);
        }
        assert!(
            sitemap(&app, "?site=a").await.contains("https://a.example.com/vn/bai-viet/x-2</loc>")
        );
    })
    .await
    .unwrap();
}
