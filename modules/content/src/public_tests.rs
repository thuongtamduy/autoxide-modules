//! Test endpoint công khai (`public.rs`, `public_http.rs`): tra địa chỉ, chuyển hướng / đã gỡ, đầu vào sai, cache,
//! tiền tố bài viết theo khách. Danh sách, trang chuyên mục / tác giả, số truy vấn và cách ly khách ở
//! `public_list_tests.rs`. Chạy trên SQLite và PostgreSQL như mọi test của module.

use std::sync::Arc;

use autoxide_kernel::event::Outbox;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::addresses::AddressBook;
use crate::public::PublicService;
use crate::public_resolve::{Moved, Resolved};
use crate::redirects::RedirectService;
use crate::support_tests::stored;

pub(crate) const PUBLISHER: [&str; 5] =
    ["content.read", "content.write", "content.delete", "content.publish", "content.manage"];
const ADA: u128 = 0xada;

/// `ada` có mọi quyền của `content`. Người đọc website gọi không token.
pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &PUBLISHER)
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// `POST` của `ada`, trả (mã, thân).
pub(crate) async fn send(app: &TestApp, uri: &str, body: Value) -> (StatusCode, Value) {
    let answer = app.post(uri).token("ada").json(body).send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// Tạo mục (nháp), trả id.
pub(crate) async fn entry(
    app: &TestApp,
    kind: &str,
    locale: &str,
    title: &str,
    slug: &str,
) -> String {
    let body = json!({"kind": kind, "locale": locale, "title": title, "slug": slug,
        "excerpt": format!("Tóm tắt {title}")});
    let (status, created) = send(app, "/api/v1/content/entries", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// Đăng / gỡ / lưu trữ (`action`) bỏ qua kiểm phiên bản.
pub(crate) async fn act(app: &TestApp, id: &str, action: &str) {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/{action}"))
        .token("ada")
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{action}: {}", answer.json());
}

/// Tạo rồi đăng, trả id.
pub(crate) async fn published(
    app: &TestApp,
    kind: &str,
    locale: &str,
    title: &str,
    slug: &str,
) -> String {
    let id = entry(app, kind, locale, title, slug).await;
    act(app, &id, "publish").await;
    id
}

/// Sửa nháp bỏ qua kiểm phiên bản.
pub(crate) async fn patch(app: &TestApp, id: &str, change: Value) {
    let answer = app
        .patch(&format!("/api/v1/content/entries/{id}"))
        .token("ada")
        .header("if-match", "*")
        .json(change)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
}

/// `PUT` của `ada` với `If-Match: *`.
pub(crate) async fn put(app: &TestApp, uri: &str, body: Value) {
    let answer = app.put(uri).token("ada").header("if-match", "*").json(body).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{uri}: {}", answer.json());
}

/// Tạo chuyên mục / thẻ với tên theo từng ngôn ngữ `(locale, name, slug)`, trả id.
pub(crate) async fn term(app: &TestApp, kind: &str, texts: &[(&str, &str, &str)]) -> String {
    let translations: Vec<Value> = texts
        .iter()
        .map(|(locale, name, slug)| json!({"locale": locale, "name": name, "slug": slug}))
        .collect();
    let (status, created) =
        send(app, "/api/v1/content/terms", json!({"kind": kind, "translations": translations}))
            .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// Tạo hồ sơ tác giả, trả id.
pub(crate) async fn author(app: &TestApp, body: Value) -> String {
    let (status, created) = send(app, "/api/v1/content/authors", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// `GET …/public/resolve` không token.
async fn resolve(app: &TestApp, locale: &str, path: &str) -> (StatusCode, Value) {
    let uri = format!("/api/v1/content/public/resolve?locale={locale}&path={path}");
    let answer = app.get(&uri).send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// Bài và trang đã đăng tra được theo địa chỉ đầy đủ; bài viết nằm dưới tiền tố `/bai-viet`. Nháp không bao giờ lộ: bài
/// chưa đăng là 404, bài đang đăng mà nháp đã sửa vẫn trả bản đã đăng.
#[tokio::test]
async fn tra_dia_chi_chi_tra_ban_da_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = published(&app, "post", "vi", "Đường đến Đà Lạt", "da-lat").await;
        let page = published(&app, "page", "vi", "Giới thiệu", "gioi-thieu").await;
        let draft = entry(&app, "post", "vi", "NHÁP-BÍ-MẬT", "nhap").await;
        patch(&app, &post, json!({"title": "SỬA-CHƯA-ĐĂNG"})).await;

        let (status, found) = resolve(&app, "vi", "/bai-viet/da-lat").await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["data"]["result"], "entry");
        let shown = &found["data"]["entry"];
        assert_eq!(shown["id"], post.as_str());
        assert_eq!(shown["kind"], "post");
        assert_eq!(shown["title"], "Đường đến Đà Lạt");
        assert_eq!(shown["path"], "/bai-viet/da-lat");
        assert_eq!(shown["body"]["type"], "doc");
        assert_eq!(found["data"]["redirect"], Value::Null);
        // Chỉ trường công khai: không người tạo, trạng thái, nháp chưa đăng.
        for hidden in ["created_by", "status", "has_unpublished_changes", "version"] {
            assert!(shown.get(hidden).is_none(), "{hidden}: {shown}");
        }
        assert!(!found.to_string().contains("SỬA-CHƯA-ĐĂNG"));

        // Query, `/` cuối được bỏ như nguồn chuyển hướng.
        let (status, again) = resolve(&app, "vi", "/bai-viet/da-lat?x=1").await;
        assert_eq!(status, StatusCode::OK, "{again}");
        let (status, again) = resolve(&app, "vi", "/bai-viet/da-lat/").await;
        assert_eq!(status, StatusCode::OK, "{again}");

        let (status, found) = resolve(&app, "vi", "/gioi-thieu").await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["data"]["entry"]["id"], page.as_str());
        assert_eq!(found["data"]["entry"]["path"], "/gioi-thieu");

        // Bài viết chỉ ở dưới tiền tố; trang không ở dưới tiền tố.
        for wrong in ["/da-lat", "/bai-viet/gioi-thieu", "/bai-viet", "/bai-viet/nhap"] {
            let (status, missing) = resolve(&app, "vi", wrong).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}: {missing}");
            assert_eq!(missing["code"], "content.public_not_found");
            assert!(!missing.to_string().contains("NHÁP-BÍ-MẬT"));
            assert!(!missing.to_string().contains(&draft));
        }
        // Không rơi về ngôn ngữ khác: bài `vi` hỏi bằng `en` là không có.
        let (status, _) = resolve(&app, "en", "/bai-viet/da-lat").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Bản đã đăng kèm chuyên mục / thẻ (tên đúng ngôn ngữ), tác giả (không lộ tài khoản liên kết), SEO bản đã đăng và
/// bản dịch đã đăng cho hreflang.
#[tokio::test]
async fn tra_dia_chi_kem_chuyen_muc_tac_gia_seo_ban_dich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = entry(&app, "post", "vi", "Đà Lạt", "da-lat").await;
        let travel = term(&app, "category", &[("vi", "Du lịch", "du-lich"), ("en", "Travel", "travel")]).await;
        let food = term(&app, "tag", &[("vi", "Ẩm thực", "am-thuc")]).await;
        put(&app, &format!("/api/v1/content/entries/{post}/terms"), json!({"term_ids": [travel, food]}))
            .await;
        let linked_user = "0190a0b0-0000-7000-8000-00000000abcd";
        let an = author(&app, json!({"name": "An", "slug": "an", "bio": "Viết về du lịch.",
            "user_id": linked_user}))
        .await;
        put(&app, &format!("/api/v1/content/entries/{post}/authors"), json!({"author_ids": [an]})).await;
        put(&app, &format!("/api/v1/content/entries/{post}/seo"),
            json!({"meta_title": "Đà Lạt mùa sương", "meta_description": "Đi Đà Lạt.", "noindex": true}))
        .await;
        act(&app, &post, "publish").await;
        // SEO nháp sửa sau khi đăng: website vẫn thấy bản đã đăng.
        put(&app, &format!("/api/v1/content/entries/{post}/seo"), json!({"meta_title": "SEO-NHÁP"})).await;

        // Bản dịch `en` (đăng) và `ja`… không bật; bản dịch nháp không được liệt kê.
        let (status, created) = send(&app, &format!("/api/v1/content/entries/{post}/translations"),
            json!({"locale": "en", "title": "Da Lat", "slug": "da-lat-en"}))
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let english = created["data"]["id"].as_str().unwrap().to_owned();

        let (_, found) = resolve(&app, "vi", "/bai-viet/da-lat").await;
        let shown = &found["data"]["entry"];
        assert_eq!(shown["categories"], json!([{"id": travel, "name": "Du lịch", "slug": "du-lich", "path": "/chuyen-muc/du-lich", "href": "/chuyen-muc/du-lich"}]));
        assert_eq!(shown["tags"], json!([{"id": food, "name": "Ẩm thực", "slug": "am-thuc", "path": "/the/am-thuc", "href": "/the/am-thuc"}]));
        assert_eq!(
            shown["authors"],
            json!([{"id": an, "name": "An", "slug": "an", "bio": "Viết về du lịch.", "photo_file_id": null, "photo_url": null, "photo": null, "ai": {"label": null, "reviewed": false, "notice_required": false}}])
        );
        assert!(!found.to_string().contains(linked_user), "tài khoản liên kết lộ ra: {found}");
        assert_eq!(shown["seo"]["meta_title"], "Đà Lạt mùa sương");
        assert_eq!(shown["seo"]["noindex"], true);
        assert_eq!(shown["seo"]["og_file_id"], Value::Null);
        assert_eq!(shown["translations"], json!([]), "bản dịch nháp không được liệt kê");

        act(&app, &english, "publish").await;
        let (_, found) = resolve(&app, "vi", "/bai-viet/da-lat").await;
        assert_eq!(
            found["data"]["entry"]["translations"],
            json!([{"locale": "en", "path": "/bai-viet/da-lat-en", "href": "/en/bai-viet/da-lat-en"}])
        );
        // Bản `en`: tên chuyên mục tiếng Anh; thẻ không có tên `en` thì bỏ (không rơi về `vi`). Chuyên mục / thẻ /
        // tác giả gắn theo mục, nên bản dịch chưa gắn gì.
        let (status, found) = resolve(&app, "en", "/bai-viet/da-lat-en").await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["data"]["entry"]["translations"], json!([{"locale": "vi", "path": "/bai-viet/da-lat", "href": "/bai-viet/da-lat"}]));
        put(&app, &format!("/api/v1/content/entries/{english}/terms"), json!({"term_ids": [travel, food]}))
            .await;
        let (_, found) = resolve(&app, "en", "/bai-viet/da-lat-en").await;
        assert_eq!(found["data"]["entry"]["categories"][0]["name"], "Travel");
        assert_eq!(found["data"]["entry"]["tags"], json!([]));

        // Gỡ bản `en`: không còn trong hreflang của bản `vi`.
        act(&app, &english, "unpublish").await;
        let (_, found) = resolve(&app, "vi", "/bai-viet/da-lat").await;
        assert_eq!(found["data"]["entry"]["translations"], json!([]));
    })
    .await
    .unwrap();
}

/// Địa chỉ cũ của bài đổi slug → chuyển hướng 301 tới địa chỉ mới (ghép lại tiền tố); thôi đăng → 410. Chuyển hướng
/// tay `site` ở đúng địa chỉ đầy đủ thắng chuyển hướng tự động của bài viết; bản đang đăng thắng mọi chuyển hướng.
#[tokio::test]
async fn chuyen_huong_va_da_go() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = published(&app, "post", "vi", "Tin", "tin-cu").await;
        patch(&app, &post, json!({"slug": "tin-moi"})).await;
        act(&app, &post, "publish").await;

        let (status, found) = resolve(&app, "vi", "/bai-viet/tin-cu").await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["data"]["result"], "redirect");
        assert_eq!(found["data"]["redirect"], json!({"status": 301, "location": "/bai-viet/tin-moi", "href": "/bai-viet/tin-moi"}));
        assert_eq!(found["data"]["entry"], Value::Null);

        // Chuyển hướng tay `site` ở địa chỉ đầy đủ thắng chuyển hướng `post` tự động.
        let (status, made) = send(
            &app,
            "/api/v1/content/redirects",
            json!({"locale": "vi", "from_path": "/bai-viet/tin-cu", "to_url": "https://example.com/x",
                "status_code": 302}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let (_, found) = resolve(&app, "vi", "/bai-viet/tin-cu").await;
        assert_eq!(
            found["data"]["redirect"],
            json!({"status": 302, "location": "https://example.com/x", "href": "https://example.com/x"})
        );

        // Bản đang đăng thắng chuyển hướng tay ở cùng địa chỉ.
        let (status, made) = send(
            &app,
            "/api/v1/content/redirects",
            json!({"locale": "vi", "from_path": "/bai-viet/tin-moi", "to_url": "/khac"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let (_, found) = resolve(&app, "vi", "/bai-viet/tin-moi").await;
        assert_eq!(found["data"]["result"], "entry");

        // Thôi đăng: chuyển hướng tự động thành 410; chuyển hướng tay `site` ở `/bai-viet/tin-moi` giờ lộ ra.
        act(&app, &post, "unpublish").await;
        let (status, found) = resolve(&app, "vi", "/bai-viet/tin-moi").await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["data"]["redirect"], json!({"status": 301, "location": "/khac", "href": "/khac"}));
        let (status, made) = send(
            &app,
            "/api/v1/content/redirects",
            json!({"locale": "vi", "from_path": "/het", "status_code": 410}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let uri = "/api/v1/content/public/resolve?locale=vi&path=/het";
        let gone = app.get(uri).send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::GONE, "{}", gone.json());
        assert_eq!(gone.json()["code"], "content.public_gone");
        // 404 / 410 được cache ngắn như trang công khai.
        assert!(
            gone.header("cache-control").starts_with("public"),
            "{}",
            gone.header("cache-control")
        );
    })
    .await
    .unwrap();
}

/// Tiền tố `/blog` nằm đúng trang `/blog` đang đăng (lúc lưu thì bị từ chối; ở đây như đã có từ trước): trang con `/blog/x` và bài viết `x` trùng địa
/// chỉ đầy đủ thì trang thắng (như chuyển hướng `site` thắng `post`); trang `/blog` vẫn là trang.
#[tokio::test]
async fn trang_thang_bai_viet_trung_dia_chi() {
    TestDatabase::run(async |test| {
        let mut permissions = PUBLISHER.to_vec();
        permissions.push("kernel.settings.manage");
        let app = TestApp::builder(test).user("ada", ADA, &permissions).module(crate::module());
        let app = app.build().await.unwrap();
        let blog = published(&app, "page", "vi", "Blog", "blog").await;
        let post = published(&app, "post", "vi", "Bài X", "x").await;
        let uri = "/api/v1/kernel/settings/content.post_prefix";
        let set = app.put(uri).token("ada").json(json!({"value": "/blog"})).send().await.unwrap();
        assert_eq!(set.status_code(), StatusCode::CONFLICT, "{}", set.text());
        stored(&app, "ada", "content.post_prefix", "/blog").await;
        let (_, found) = resolve(&app, "vi", "/blog/x").await;
        assert_eq!(found["data"]["entry"]["id"], post.as_str());
        // Trang con mới ở dưới tiền tố bị từ chối; trang có từ trước (ở đây: đổi tiền tố đi rồi về) thì vẫn thắng.
        let set = app.delete(uri).token("ada").send().await.unwrap();
        assert!(set.status_code().is_success(), "{}", set.text());
        let (status, created) = send(&app, "/api/v1/content/entries",
            json!({"kind": "page", "locale": "vi", "title": "Trang X", "slug": "x-trang", "parent_id": blog}))
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let child = created["data"]["id"].as_str().unwrap().to_owned();
        patch(&app, &child, json!({"slug": "x"})).await;
        act(&app, &child, "publish").await;
        stored(&app, "ada", "content.post_prefix", "/blog").await;
        let (_, found) = resolve(&app, "vi", "/blog/x").await;
        assert_eq!(found["data"]["entry"]["id"], child.as_str());
        let (_, found) = resolve(&app, "vi", "/blog").await;
        assert_eq!(found["data"]["entry"]["id"], blog.as_str());
    })
    .await
    .unwrap();
}

/// Bài đã gỡ (không còn chuyển hướng nào trỏ tới địa chỉ khác) trả 410 ở địa chỉ của nó.
#[tokio::test]
async fn bai_thoi_dang_tra_410() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = published(&app, "post", "vi", "Tin", "tin").await;
        act(&app, &post, "archive").await;
        let (status, gone) = resolve(&app, "vi", "/bai-viet/tin").await;
        assert_eq!(status, StatusCode::GONE, "{gone}");
        assert_eq!(gone["code"], "content.public_gone");
        assert!(!gone.to_string().contains(&post));
    })
    .await
    .unwrap();
}

/// Đầu vào sai → 400 có `code`; không có gì ở địa chỉ → 404.
#[tokio::test]
async fn dau_vao_sai_tra_400() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for (locale, path, code) in [
            ("Tiếng%20Việt", "/a", "content.public_locale_invalid"),
            ("VI", "/a", "content.public_locale_invalid"),
            ("fr", "/a", "content.locale_not_allowed"),
            ("vi", "khong-gach", "content.public_path_invalid"),
            ("vi", "/a/../b", "content.public_path_invalid"),
            ("vi", "/a%ZZ", "content.public_path_invalid"),
            ("vi", "/a%5Cb", "content.public_path_invalid"),
        ] {
            let (status, problem) = resolve(&app, locale, path).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{locale} {path}: {problem}");
            assert_eq!(problem["code"], code, "{locale} {path}");
        }
        let long = format!("/{}", "a".repeat(3000));
        let (status, problem) = resolve(&app, "vi", &long).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
        // Thiếu tham số bắt buộc: lỗi kiểm request của core (422, `errors` nêu tham số), không phải 404.
        let missing = app.get("/api/v1/content/public/resolve?locale=vi").send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let missing = app.get("/api/v1/content/public/entries").send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        // Lỗi đầu vào không được cache công khai.
        let (status, _) = resolve(&app, "fr", "/a").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let answer =
            app.get("/api/v1/content/public/resolve?locale=fr&path=/a").send().await.unwrap();
        assert!(
            !answer.header("cache-control").starts_with("public"),
            "{}",
            answer.header("cache-control")
        );
    })
    .await
    .unwrap();
}

/// Cache: thành công có `Cache-Control` công khai và ETag; gửi lại `If-None-Match` → 304. Request có đăng nhập không
/// bao giờ cache chung.
#[tokio::test]
async fn cache_va_etag() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        published(&app, "post", "vi", "Tin", "tin").await;
        for uri in [
            "/api/v1/content/public/resolve?locale=vi&path=/bai-viet/tin",
            "/api/v1/content/public/entries?locale=vi",
        ] {
            let first = app.get(uri).send().await.unwrap();
            assert_eq!(first.status_code(), StatusCode::OK);
            assert!(
                first.header("cache-control").starts_with("public"),
                "{}",
                first.header("cache-control")
            );
            let etag = first.header("etag").to_owned();
            assert!(!etag.is_empty(), "{uri}: thiếu ETag");
            let again = app.get(uri).header("if-none-match", &etag).send().await.unwrap();
            assert_eq!(again.status_code(), StatusCode::NOT_MODIFIED, "{uri}");
            let signed_in = app.get(uri).token("ada").send().await.unwrap();
            assert!(signed_in.header("cache-control").starts_with("private"), "{uri}");
        }
        let missing = app
            .get("/api/v1/content/public/resolve?locale=vi&path=/khong-co")
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status_code(), StatusCode::NOT_FOUND);
        assert!(missing.header("cache-control").starts_with("public"));
    })
    .await
    .unwrap();
}

/// Tiền tố bài viết theo khách (`content.post_prefix`): đổi tiền tố là đổi địa chỉ đầy đủ của bài và đích chuyển
/// hướng của bài; `/` = không tiền tố, khi đó trang thắng bài viết cùng địa chỉ.
#[tokio::test]
async fn tien_to_bai_viet_theo_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let post = published(&app, "post", "vi", "Bài A", "a").await;
        let page = published(&app, "page", "vi", "Trang A", "a").await;
        patch(&app, &post, json!({"slug": "b"})).await;
        act(&app, &post, "publish").await;

        let settings = Arc::new(autoxide_testkit::FakeTenantSettings::default());
        let book = || AddressBook::plain(Some(settings.clone()));
        let redirects = Arc::new(RedirectService::new(
            Outbox::standalone("content", crate::redirects::events()),
            book(),
        ));
        let sites = Arc::new(crate::sites::SiteDirectory::new(Some(settings.clone())));
        let service = PublicService::new(book(), redirects, sites, None);
        let id_at = async |path: &str| match service
            .resolve(&tenant, crate::api::SiteChoice::Tenant, Some("vi"), path)
            .await
        {
            Ok(Resolved::Entry(entry)) => Some(entry.published.entry_id.to_string()),
            _ => None,
        };
        assert_eq!(id_at("/bai-viet/b").await.as_deref(), Some(post.as_str()));

        settings.set(tenant.id(), "content.post_prefix", "/tin-tuc");
        assert_eq!(id_at("/tin-tuc/b").await.as_deref(), Some(post.as_str()));
        assert_eq!(id_at("/bai-viet/b").await, None);
        match service
            .resolve(&tenant, crate::api::SiteChoice::Tenant, Some("vi"), "/tin-tuc/a")
            .await
            .unwrap()
        {
            Resolved::Redirect(Moved { status, location, .. }) => {
                assert_eq!((status, location.as_str()), (301, "/tin-tuc/b"));
            }
            _ => unreachable!("địa chỉ cũ phải là chuyển hướng"),
        }
        let entry = match service
            .resolve(&tenant, crate::api::SiteChoice::Tenant, Some("vi"), "/tin-tuc/b")
            .await
            .unwrap()
        {
            Resolved::Entry(entry) => entry,
            _ => unreachable!("bài đang đăng"),
        };
        assert_eq!(entry.place.path, "/tin-tuc/b");

        // Không tiền tố: `/a` là trang (trang thắng), `/b` là bài viết.
        settings.set(tenant.id(), "content.post_prefix", "/");
        assert_eq!(id_at("/a").await.as_deref(), Some(page.as_str()));
        assert_eq!(id_at("/b").await.as_deref(), Some(post.as_str()));
    })
    .await
    .unwrap();
}

/// Website không có tiền tố bài viết: một trang cũ đã gỡ để lại 410 ở địa chỉ mà bài viết dùng lại rồi đổi đi. Địa chỉ đó
/// dẫn tới bài viết, không báo "đã gỡ"; không bài viết nào từng ở đó thì vẫn 410.
#[tokio::test]
async fn trang_cu_da_go_khong_che_chuyen_huong_cua_bai_viet() {
    TestDatabase::run(async |test| {
        let mut boss = PUBLISHER.to_vec();
        boss.push("kernel.settings.manage");
        let app = TestApp::builder(test).user("ada", ADA, &boss).module(crate::module());
        let app = app.build().await.unwrap();
        let answer = app
            .put("/api/v1/kernel/settings/content.post_prefix")
            .token("ada")
            .json(json!({"value": "/"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        let old = published(&app, "page", "vi", "Khuyến mãi", "khuyen-mai").await;
        act(&app, &old, "unpublish").await;
        assert_eq!(resolve(&app, "vi", "/khuyen-mai").await.0, StatusCode::GONE);
        let post = published(&app, "post", "vi", "Bài khuyến mãi", "khuyen-mai").await;
        patch(&app, &post, json!({"slug": "khuyen-mai-2027"})).await;
        act(&app, &post, "publish").await;
        let (status, found) = resolve(&app, "vi", "/khuyen-mai").await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["data"]["redirect"]["location"], "/khuyen-mai-2027");
        // Trang cũ đăng lại ở đó: trang thắng, như trước.
        act(&app, &old, "publish").await;
        assert_eq!(resolve(&app, "vi", "/khuyen-mai").await.1["data"]["result"], "entry");
    })
    .await
    .unwrap();
}
