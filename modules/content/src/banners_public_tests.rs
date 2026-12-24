//! Test endpoint công khai của vị trí hiển thị (`banners_public.rs`): khung giờ (mốc đặt trong database so với
//! đồng hồ của test), bật / tắt, đúng ngôn ngữ không rơi về ngôn ngữ khác, thứ tự, chỉ trường công khai, cache tính tới
//! mốc bắt đầu / hết giờ, ETag / 304, số câu SQL không tăng theo số banner, cách ly khách (hai khách chung database
//! cùng khoá vị trí). Chạy trên SQLite và PostgreSQL như mọi test của module.

use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::banners::Banner;
use crate::banners_tests::{banner, placement};

const MANAGER: [&str; 2] = ["content.read", "content.placements.manage"];
const ADA: u128 = 0xada;

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test).user("ada", ADA, &MANAGER).module(crate::module()).build().await.unwrap()
}

/// Đọc công khai (không token); trả (mã, thân).
async fn public(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let answer = app.get(uri).send().await.unwrap();
    (answer.status_code(), answer.json())
}

fn titles(body: &Value) -> Vec<String> {
    body["data"]["banners"]
        .as_array()
        .unwrap_or_else(|| panic!("{body}"))
        .iter()
        .map(|banner| banner["title"].as_str().unwrap().to_owned())
        .collect()
}

/// Đặt khung giờ của banner `id` thẳng trong database.
async fn set_window(
    tenant: &TenantContext,
    id: &str,
    starts_at: Option<Timestamp>,
    ends_at: Option<Timestamp>,
) {
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<Banner>()
        .set(Banner::STARTS_AT, starts_at)
        .set(Banner::ENDS_AT, ends_at)
        .filter(Banner::ID.eq(Uuid::parse_str(id).unwrap()))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

fn minutes(count: i64) -> Duration {
    Duration::from_mins(count)
}

/// Chỉ banner đã bật, trong khung giờ, đúng ngôn ngữ, theo thứ tự; chỉ trường công khai. Lùi / đẩy mốc giờ trong
/// database thì danh sách đổi theo. Ngôn ngữ chưa bật / sai dạng 400; vị trí không có 404 (cache ngắn).
#[tokio::test]
async fn chi_hien_banner_dang_trong_khung_gio() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        placement(&app, "ada", "home.hero", "Trang chủ").await;
        let uri = "/api/v1/content/public/placements/home.hero?locale=vi";
        let (status, empty) = public(&app, uri).await;
        assert_eq!(status, StatusCode::OK, "{empty}");
        assert_eq!(titles(&empty), Vec::<String>::new());

        let always = banner(
            &app,
            "ada",
            "home.hero",
            json!({"title": "Luôn", "subtitle": "Phụ", "link_url": "/a"}),
        )
        .await;
        let later = banner(
            &app,
            "ada",
            "home.hero",
            json!({"title": "Sắp tới", "starts_at": "2099-01-01T00:00:00Z"}),
        )
        .await;
        let ended = banner(&app, "ada", "home.hero", json!({"title": "Đã hết"})).await;
        banner(&app, "ada", "home.hero", json!({"title": "Tắt", "enabled": false})).await;
        banner(&app, "ada", "home.hero", json!({"title": "English", "locale": "en"})).await;
        let now = Timestamp::now();
        set_window(&tenant, &ended, Some(now - minutes(120)), Some(now - minutes(60))).await;

        let (status, body) = public(&app, uri).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(titles(&body), ["Luôn"]);
        assert_eq!(
            (body["data"]["key"].as_str(), body["data"]["locale"].as_str()),
            (Some("home.hero"), Some("vi"))
        );
        let shown = body["data"]["banners"][0].as_object().unwrap();
        let mut fields: Vec<&str> = shown.keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "ai",
                "id",
                "image",
                "image_file_id",
                "image_url",
                "link_url",
                "mobile_image",
                "mobile_image_file_id",
                "mobile_image_url",
                "subtitle",
                "title"
            ]
        );
        assert_eq!(shown["id"], always.as_str());

        // Tới giờ bắt đầu (lùi mốc trong database): hiện, theo thứ tự tạo.
        set_window(&tenant, &later, Some(now - minutes(1)), Some(now + minutes(60))).await;
        let (_, body) = public(&app, uri).await;
        assert_eq!(titles(&body), ["Luôn", "Sắp tới"]);
        // Hết giờ: thôi hiện. Mốc kết thúc đúng bằng "bây giờ" đã tính là hết (khung giờ không gồm mốc cuối).
        set_window(&tenant, &always, None, Some(now - minutes(1))).await;
        let (_, body) = public(&app, uri).await;
        assert_eq!(titles(&body), ["Sắp tới"]);

        // Không rơi về ngôn ngữ khác.
        let (_, english) =
            public(&app, "/api/v1/content/public/placements/home.hero?locale=en").await;
        assert_eq!(titles(&english), ["English"]);
        for (query, code) in [
            ("locale=fr", "content.locale_not_allowed"),
            ("locale=VI", "content.public_locale_invalid"),
        ] {
            let answer = app
                .get(&format!("/api/v1/content/public/placements/home.hero?{query}"))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::BAD_REQUEST, "{query}");
            assert_eq!(answer.json()["code"], code);
            assert!(!answer.header("cache-control").starts_with("public"), "{query}");
        }
        for key in ["khong-co", "Sai%20Dang"] {
            let answer = app
                .get(&format!("/api/v1/content/public/placements/{key}?locale=vi"))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{key}");
            assert_eq!(answer.json()["code"], "content.public_placement_not_found");
            assert!(answer.header("cache-control").starts_with("public"), "{key}");
        }
    })
    .await
    .unwrap();
}

/// Cache: không banner nào có mốc, hay mốc còn xa hơn thời hạn CDN (mặc định 60 giây) → đủ thời hạn đó; mốc gần hơn →
/// `s-maxage` đúng tới mốc và không `stale-while-revalidate` qua nó; trình duyệt luôn hỏi lại. Có ETag, gửi lại
/// `If-None-Match` → 304. Request có đăng nhập không cache chung.
#[tokio::test]
async fn cache_khong_vuot_moc_gio() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        placement(&app, "ada", "home.hero", "Trang chủ").await;
        let uri = "/api/v1/content/public/placements/home.hero?locale=vi";
        let id = banner(&app, "ada", "home.hero", json!({"title": "A"})).await;
        let soon = banner(&app, "ada", "home.hero", json!({"title": "Sắp", "enabled": true})).await;
        // Đồng hồ đứng yên: số giây trong header so được chính xác.
        let now = app.clock().now();
        app.clock().set(now);
        let seconds = |count: i64| Some(now + Duration::from_secs(count));
        let policy = |shared: i64, stale: i64| {
            let stale = match stale {
                0 => String::new(),
                stale => format!(", stale-while-revalidate={stale}"),
            };
            format!("public, max-age=0, s-maxage={shared}{stale}")
        };
        // (khung giờ của "A", khung giờ của "Sắp", header mong đợi, banner đang hiện). Số giây tới mốc trừ một giây.
        let past = Some(now - minutes(5));
        let cases = [
            ((None, None), (None, None), policy(60, 300), vec!["A", "Sắp"]),
            ((None, seconds(3 * 86_400)), (None, None), policy(60, 300), vec!["A", "Sắp"]),
            // "A" hết giờ sau 31 giây.
            ((None, seconds(31)), (None, None), policy(30, 0), vec!["A", "Sắp"]),
            // "Sắp" bắt đầu sau 46 giây.
            ((None, None), (seconds(46), None), policy(45, 0), vec!["A"]),
            // Mốc sau 101 giây: đủ 60 giây, phần giữ thêm không quá mốc.
            ((None, None), (seconds(101), None), policy(60, 40), vec!["A"]),
            // Mốc đã qua không tính.
            ((past, None), (past, past), policy(60, 300), vec!["A"]),
        ];
        for (first, second, expected, shown) in cases {
            set_window(&tenant, &id, first.0, first.1).await;
            set_window(&tenant, &soon, second.0, second.1).await;
            let answer = app.get(uri).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK);
            assert_eq!(answer.header("cache-control"), expected, "{first:?} {second:?}");
            assert_eq!(titles(&answer.json()), shown);
            let etag = answer.header("etag").to_owned();
            assert!(!etag.is_empty(), "thiếu ETag");
            let again = app.get(uri).header("if-none-match", &etag).send().await.unwrap();
            assert_eq!(again.status_code(), StatusCode::NOT_MODIFIED);
        }
        // Đăng nhập: không cache chung.
        let signed_in = app.get(uri).token("ada").send().await.unwrap();
        assert!(
            signed_in.header("cache-control").starts_with("private"),
            "{}",
            signed_in.header("cache-control")
        );
    })
    .await
    .unwrap();
}

/// Không N+1: số câu SQL của endpoint công khai như nhau với 2 hay 20 banner (có ảnh hay không, có khung giờ).
#[tokio::test]
async fn so_truy_van_khong_tang_theo_so_banner() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        placement(&app, "ada", "home.hero", "Trang chủ").await;
        let uri = "/api/v1/content/public/placements/home.hero?locale=vi";
        let measure = async |expected: usize| {
            // Lần đầu nạp cache cài đặt theo khách của core; đo lần sau.
            app.get(uri).send().await.unwrap();
            let (answer, statements) = app.statements(app.get(uri).send()).await;
            let answer = answer.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK);
            assert_eq!(titles(&answer.json()).len(), expected);
            assert!(!statements.is_empty(), "không đo được câu nào");
            statements.len()
        };
        let add = async |index: usize| {
            let body = json!({"title": format!("Banner {index}"), "link_url": format!("/b/{index}"),
                "ends_at": "2099-01-01T00:00:00Z"});
            banner(&app, "ada", "home.hero", body).await;
        };
        for index in 0..2 {
            add(index).await;
        }
        let few = measure(2).await;
        for index in 2..20 {
            add(index).await;
        }
        let many = measure(20).await;
        assert_eq!(few, many, "số câu SQL tăng theo số banner (N+1)");
        assert!(many <= 2, "endpoint công khai chạy {many} câu");
        println!("số câu SQL (vị trí công khai): {many}");
    })
    .await
    .unwrap();
}

/// Ba khách — hai chung một database, một database riêng — cùng khoá vị trí `home.hero`: mỗi khách chỉ thấy banner
/// của mình qua endpoint công khai và API quản trị; khách không có vị trí nhận 404; không route đọc / tool nào lộ dữ
/// liệu sang khách khác; ghi chéo khách (sửa / xoá banner, sắp lại bằng id của khách khác) không được.
#[tokio::test]
async fn khach_khong_thay_banner_cua_nhau() {
    TestDatabase::run(async |test| {
        let tenants = ["shared", "neighbour", "own"];
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant("neighbour")
            .tenant("empty")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &MANAGER)
            .user_in("neighbour", "token-neighbour", ADA, &MANAGER)
            .user_in("own", "token-own", ADA, &MANAGER)
            .user_in("empty", "token-empty", ADA, &MANAGER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let mut ids = Vec::new();
        for tenant in tenants {
            let token = format!("token-{tenant}");
            let marker = format!("LEAK-{tenant}");
            placement(&app, &token, "home.hero", &marker).await;
            ids.push(
                banner(&app, &token, "home.hero", json!({"title": marker, "link_url": "/a"})).await,
            );
        }
        let uri = "/api/v1/content/public/placements/home.hero?locale=vi";
        for tenant in tenants {
            let answer = app.get(uri).header("autoxide-tenant", tenant).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{tenant}");
            let body = answer.text();
            assert!(body.contains(&format!("LEAK-{tenant}")), "{tenant}: {body}");
            for other in tenants.iter().filter(|other| **other != tenant) {
                assert!(!body.contains(&format!("LEAK-{other}")), "{tenant}: {body}");
            }
        }
        let answer = app.get(uri).header("autoxide-tenant", "empty").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        assert!(!answer.text().contains("LEAK-"));

        // Ghi chéo khách bằng id của khách khác: như không có.
        for (index, owner) in tenants.iter().enumerate() {
            for other in tenants.iter().filter(|other| *other != owner) {
                let token = format!("token-{other}");
                let banner_uri = format!("/api/v1/content/banners/{}", ids[index]);
                let changed = app
                    .put(&banner_uri)
                    .token(&token)
                    .header("if-match", "*")
                    .json(json!({"title": "Sửa chéo"}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(changed.status_code(), StatusCode::NOT_FOUND);
                let removed = app
                    .delete(&banner_uri)
                    .token(&token)
                    .header("if-match", "*")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(removed.status_code(), StatusCode::NOT_FOUND);
                let reordered = app
                    .put("/api/v1/content/placements/home.hero/order")
                    .token(&token)
                    .header("if-match", "*")
                    .json(json!({"locale": "vi", "banner_ids": [ids[index]]}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(reordered.status_code(), StatusCode::CONFLICT);
            }
        }
        for owner in tenants {
            for other in tenants.iter().filter(|other| **other != owner) {
                let marker = format!("LEAK-{owner}");
                let leaks =
                    leak_check(&app, &format!("token-{other}"), &marker, &[]).await.unwrap();
                assert_eq!(leaks, Vec::<String>::new());
            }
        }
    })
    .await
    .unwrap();
}
