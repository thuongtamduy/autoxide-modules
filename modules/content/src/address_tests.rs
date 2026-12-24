//! Địa chỉ và phản hồi công khai: chuẩn hoá NFC, slug trùng mã ngôn ngữ, sitemap bỏ canonical trỏ nơi khác, header
//! của 404 / 410, mô tả OpenAPI. Chạy trên SQLite và PostgreSQL như mọi test của module.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::public_tests::{PUBLISHER, act, entry, published, put, send};

const ADA: u128 = 0xada;
/// "é" gõ rời (`e` + U+0301) và gõ liền (U+00E9), đã mã hoá cho URL.
const DECOMPOSED: &str = "/cafe%CC%81";
const COMPOSED: &str = "/caf%C3%A9";

async fn app(test: &TestDatabase) -> TestApp {
    let mut permissions = PUBLISHER.to_vec();
    permissions.push("kernel.settings.manage");
    TestApp::builder(test)
        .user("ada", ADA, &permissions)
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn set(app: &TestApp, name: &str, value: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let answer = app.put(&uri).token("ada").json(json!({"value": value})).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{name}: {}", answer.json());
}

async fn get(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let answer = app.get(uri).send().await.unwrap();
    (answer.status_code(), answer.json())
}

fn resolve(path: &str) -> String {
    format!("/api/v1/content/public/resolve?locale=vi&path={path}")
}

#[tokio::test]
async fn go_lien_va_go_roi_la_mot_dia_chi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let redirect = |from: &str| json!({"from_path": from, "to_url": "/moi"});
        let (status, made) =
            send(&app, "/api/v1/content/redirects", redirect("/cafe\u{301}")).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(made["data"]["from_path"], "/caf\u{E9}");
        assert_eq!(made["data"]["source"], "manual");
        assert_eq!(made["data"]["scope"], "site");
        let (status, again) = send(&app, "/api/v1/content/redirects", redirect("/caf\u{E9}")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{again}");
        assert_eq!(again["code"], "content.redirect_exists");

        for path in [DECOMPOSED, COMPOSED] {
            let (status, found) = get(&app, &resolve(path)).await;
            assert_eq!(status, StatusCode::OK, "{path}: {found}");
            assert_eq!(found["data"]["result"], "redirect");
            assert_eq!(found["data"]["redirect"]["location"], "/moi");
        }
    })
    .await
    .unwrap();
}

/// Trang ở gốc và bài viết khi không có tiền tố bài viết không được lấy mã ngôn ngữ đang bật làm slug.
#[tokio::test]
async fn slug_trung_ma_ngon_ngu_o_cap_dau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let new = |kind: &str, slug: &str| json!({"kind": kind, "title": "Trang", "slug": slug});
        let refused = async |uri: &str, body: Value| {
            let (status, problem) = send(&app, uri, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(problem["code"], "content.slug_is_locale");
            assert_eq!(problem["errors"][0]["field"], "slug");
        };
        for slug in ["vi", "en"] {
            refused("/api/v1/content/entries", new("page", slug)).await;
        }
        // Slug tự sinh từ tiêu đề "VI": thêm hậu tố thay vì lỗi.
        let (status, made) =
            send(&app, "/api/v1/content/entries", json!({"kind": "page", "title": "VI"})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(made["data"]["slug"], "vi-2");
        // Bài có tiền tố `/bai-viet`, trang con: không ở cấp đầu.
        let post = entry(&app, "post", "vi", "Bài", "en").await;
        let parent = entry(&app, "page", "vi", "Cha", "cha").await;
        let child = json!({"kind": "page", "title": "Con", "slug": "en", "parent_id": parent});
        let (status, made) = send(&app, "/api/v1/content/entries", child).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let child = made["data"]["id"].as_str().unwrap().to_owned();

        // Chuyển trang con `en` lên gốc; đổi slug trang gốc thành `en`.
        let moved = app
            .post(&format!("/api/v1/content/entries/{child}/move"))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"parent_id": null}))
            .send()
            .await
            .unwrap();
        assert_eq!(moved.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", moved.json());
        assert_eq!(moved.json()["code"], "content.slug_is_locale");
        let patch = app
            .patch(&format!("/api/v1/content/entries/{parent}"))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"slug": "en"}))
            .send()
            .await
            .unwrap();
        assert_eq!(patch.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", patch.json());

        // Bản dịch của trang gốc: slug gửi lên bị từ chối.
        refused(
            &format!("/api/v1/content/entries/{parent}/translations"),
            json!({"locale": "en", "slug": "vi"}),
        )
        .await;

        // Không tiền tố bài viết: bài viết cũng ở cấp đầu.
        set(&app, "content.post_prefix", "/").await;
        refused("/api/v1/content/entries", new("post", "vi")).await;
        // Bài đã có slug `en` (tạo lúc còn tiền tố): gửi lại đúng slug cũ vẫn sửa được.
        let same = app
            .patch(&format!("/api/v1/content/entries/{post}"))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"slug": "en", "title": "Bài sửa"}))
            .send()
            .await
            .unwrap();
        assert_eq!(same.status_code(), StatusCode::OK, "{}", same.json());

        // Theo ngôn ngữ đang bật của khách.
        set(&app, "content.locales", "vi,fr").await;
        refused("/api/v1/content/entries", new("page", "fr")).await;
        entry(&app, "page", "fr", "Không còn là mã ngôn ngữ", "en").await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sitemap_bo_muc_co_canonical_tro_noi_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        set(&app, "content.site_url", "https://example.com").await;
        let canonical = async |id: &str, url: &str| {
            put(&app, &format!("/api/v1/content/entries/{id}/seo"), json!({"canonical_url": url}))
                .await;
            act(&app, id, "publish").await;
        };
        let own = published(&app, "post", "vi", "Chính", "chinh").await;
        canonical(&own, "https://example.com/bai-viet/chinh").await;
        let relative = published(&app, "page", "vi", "Tương đối", "tuong-doi").await;
        canonical(&relative, "/tuong-doi").await;
        let outside = published(&app, "post", "vi", "Chép", "chep").await;
        canonical(&outside, "https://other.example.com/goc").await;
        let other_page = published(&app, "page", "vi", "Trùng", "trung").await;
        canonical(&other_page, "/tuong-doi").await;
        // Bản dịch có canonical riêng trỏ nơi khác: không có trong sitemap lẫn hreflang của bản `vi`.
        let uri = format!("/api/v1/content/entries/{own}/translations");
        let (status, made) =
            send(&app, &uri, json!({"locale": "en", "title": "Main", "slug": "main"})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let english = made["data"]["id"].as_str().unwrap().to_owned();
        canonical(&english, "/bai-viet/chinh-khac").await;

        let answer = app.get("/api/v1/content/public/sitemap.xml").send().await.unwrap();
        let xml = answer.text();
        assert!(xml.contains("<loc>https://example.com/bai-viet/chinh</loc>"), "{xml}");
        assert!(xml.contains("<loc>https://example.com/tuong-doi</loc>"), "{xml}");
        assert_eq!(xml.matches("<url>").count(), 2, "{xml}");
        assert!(!xml.contains("/bai-viet/main"), "{xml}");
        assert!(!xml.contains("xhtml:link"), "{xml}");
    })
    .await
    .unwrap();
}

/// 404 / 410 của mọi endpoint công khai có `Cache-Control` và `ETag` như 200; không bao giờ thành 304.
#[tokio::test]
async fn loi_cong_khai_co_cache_control_va_etag() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let gone = json!({"from_path": "/het", "status_code": 410});
        let (status, made) = send(&app, "/api/v1/content/redirects", gone).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        published(&app, "page", "vi", "Có", "co").await;
        let good = app.get(&resolve("/co")).send().await.unwrap();
        for (uri, expected) in [
            (resolve("/khong-co"), StatusCode::NOT_FOUND),
            (resolve("/het"), StatusCode::GONE),
            ("/api/v1/content/public/terms/tag/x?locale=vi".to_owned(), StatusCode::NOT_FOUND),
            ("/api/v1/content/public/authors/x?locale=vi".to_owned(), StatusCode::NOT_FOUND),
            ("/api/v1/content/public/placements/x?locale=vi".to_owned(), StatusCode::NOT_FOUND),
            ("/api/v1/content/public/feed.xml?locale=vi".to_owned(), StatusCode::NOT_FOUND),
            ("/api/v1/content/public/sitemap.xml".to_owned(), StatusCode::NOT_FOUND),
        ] {
            let answer = app.get(&uri).send().await.unwrap();
            assert_eq!(answer.status_code(), expected, "{uri}");
            assert_eq!(answer.header("cache-control"), good.header("cache-control"), "{uri}");
            assert_eq!(answer.header("vary"), good.header("vary"), "{uri}");
            let etag = answer.header("etag").to_owned();
            assert!(etag.starts_with("W/\""), "{uri}: {etag}");
            let again = app.get(&uri).header("if-none-match", &etag).send().await.unwrap();
            assert_eq!(again.status_code(), expected, "{uri}");
            assert_eq!(again.header("etag"), etag, "{uri}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn openapi_khai_304_va_enum() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let document = serde_json::to_value(app.openapi()).unwrap();
        for path in [
            "resolve",
            "entries",
            "terms/{kind}/{slug}",
            "authors/{slug}",
            "placements/{key}",
            "sitemap.xml",
            "feed.xml",
        ] {
            let responses =
                &document["paths"][format!("/api/v1/content/public/{path}")]["get"]["responses"];
            assert!(responses["304"].is_object(), "{path}: {responses}");
            assert!(responses["200"]["headers"]["ETag"].is_object(), "{path}: {responses}");
        }
        let text = document.to_string();
        // Enum có doc trên trường bị utoipa gói thành `allOf` kèm `type: object` (không giá trị nào khớp).
        assert!(!text.contains("\"allOf\":[{\"description\""), "{text}");
        for values in [
            r#"["entry","term","redirect"]"#,
            r#"["manual","auto"]"#,
            r#"["site","post","category","tag"]"#,
        ] {
            assert!(text.contains(&format!("\"enum\":{values}")), "{values}");
        }
    })
    .await
    .unwrap();
}
