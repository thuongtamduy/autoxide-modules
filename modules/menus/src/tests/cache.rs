//! Test của module `menus`: nhóm `cache` — bộ nhớ đệm menu công khai (`APP_MENUS_PUBLIC_CACHE_SECONDS`).
//! "Lần hai không hỏi database / `content`" kiểm bằng hành vi: xoá bài bên `content` (không xoá cache) rồi đọc lại —
//! còn thấy mục cũ nghĩa là lần đọc sau lấy từ cache, không hỏi lại.

use autoxide_kernel::time::Duration;

use super::*;

const URI: &str = "/api/v1/menus/public/header?locale=vi";

async fn app_with_ttl(test: &TestDatabase, seconds: &str) -> TestApp {
    TestApp::builder(test)
        .setting("APP_MENUS_PUBLIC_CACHE_SECONDS", seconds)
        .user("ada", ADA, &EDITOR)
        .module(content::module())
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn labels(app: &TestApp) -> String {
    let answer = app.get(URI).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    shape(&answer.json()["data"]["items"])
}

async fn delete_entry(app: &TestApp, id: &str) {
    let removed = app
        .delete(&format!("/api/v1/content/entries/{id}"))
        .token("ada")
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
}

async fn create_published(app: &TestApp, title: &str) -> String {
    let id = create_entry(app, title).await;
    let published = app
        .post(&format!("/api/v1/content/entries/{id}/publish"))
        .token("ada")
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert!(published.status_code().is_success(), "{}", published.text());
    id
}

#[tokio::test]
async fn lan_hai_lay_tu_cache_va_ghi_menu_xoa_cache() {
    TestDatabase::run(async |test| {
        let app = app_with_ttl(test, "300").await;
        let (menu, v) = header_menu(&app).await;
        let about = create_published(&app, "Giới thiệu").await;
        let added =
            add_item(&app, &menu, &v, json!({"label": "Giới thiệu", "entry_id": about})).await;
        assert_eq!(added.status_code(), StatusCode::CREATED, "{}", added.json());
        let version = added.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        assert_eq!(labels(&app).await, "Giới thiệu");

        // Bài bị xoá bên `content`: cache chưa biết, lần đọc hai vẫn trả bản cũ (không hỏi lại `content`).
        delete_entry(&app, &about).await;
        assert_eq!(labels(&app).await, "Giới thiệu");

        // Ghi vào menu (thêm mục) xoá cache: lần sau dựng lại và thấy cả thay đổi bên `content`.
        let (_, _) = add_url(&app, &menu, &version, "Cửa hàng", None).await;
        assert_eq!(labels(&app).await, "Cửa hàng");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ttl_khong_tat_cache() {
    TestDatabase::run(async |test| {
        let app = app_with_ttl(test, "0").await;
        let (menu, v) = header_menu(&app).await;
        let about = create_published(&app, "Giới thiệu").await;
        let added =
            add_item(&app, &menu, &v, json!({"label": "Giới thiệu", "entry_id": about})).await;
        assert_eq!(added.status_code(), StatusCode::CREATED);
        assert_eq!(labels(&app).await, "Giới thiệu");
        delete_entry(&app, &about).await;
        assert_eq!(labels(&app).await, "");
    })
    .await
    .unwrap();
}

/// Cache có bật: khách này không bao giờ nhận menu của khách kia, và ghi ở khách này không xoá cache khách kia.
#[tokio::test]
async fn cache_khong_tron_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("APP_MENUS_PUBLIC_CACHE_SECONDS", "300")
            .tenant("shared")
            .tenant_dedicated("own")
            .domain("shared", "shared.example.com")
            .domain("own", "own.example.com")
            .user_in("shared", "token-shared", ADA, &EDITOR)
            .user_in("own", "token-own", ADA, &EDITOR)
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (token, host) in
            [("token-shared", "shared.example.com"), ("token-own", "own.example.com")]
        {
            let (status, created) = create_menu(
                &app,
                token,
                json!({"name": token, "location": "header", "locale": "vi"}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id = created["data"]["id"].as_str().unwrap().to_owned();
            let version = created["data"]["version"].as_str().unwrap().to_owned();
            let added = app
                .post(&format!("/api/v1/menus/{id}/items"))
                .token(token)
                .header("if-match", &etag(&version))
                .json(json!({"label": format!("Của {token}"), "url": "/x"}))
                .send()
                .await
                .unwrap();
            assert_eq!(added.status_code(), StatusCode::CREATED, "{}", added.json());
            // Hai lượt: lượt hai đi qua cache; cả hai lượt đều chỉ thấy menu của chính khách.
            for _ in 0..2 {
                let mine = app.get(URI).header("host", host).send().await.unwrap();
                assert_eq!(mine.status_code(), StatusCode::OK, "{}", mine.json());
                assert_eq!(mine.json()["data"]["items"][0]["label"], format!("Của {token}"));
            }
        }
        // Đọc xen kẽ sau khi cả hai đã vào cache: vẫn đúng chủ.
        for (token, host) in
            [("token-shared", "shared.example.com"), ("token-own", "own.example.com")]
        {
            let mine = app.get(URI).header("host", host).send().await.unwrap();
            assert_eq!(mine.json()["data"]["items"][0]["label"], format!("Của {token}"));
        }
    })
    .await
    .unwrap();
}

/// Badge có hạn: CDN chỉ được giữ menu tới lúc badge bật / tắt, và bộ nhớ đệm trong tiến trình cũng dựng lại đúng lúc đó
/// dù TTL còn dài.
#[tokio::test]
async fn cache_khong_giu_qua_luc_badge_doi() {
    TestDatabase::run(async |test| {
        let app = app_with_ttl(test, "3600").await;
        let (menu, v) = header_menu(&app).await;
        // Đồng hồ đứng yên (chỉ chạy khi test vặn): số giây trong header so được chính xác.
        let now = app.clock().now();
        app.clock().set(now);
        let at = |seconds: i64| now + Duration::from_secs(seconds);
        let badge = json!({"text": "Mới", "tone": "new", "from": at(31), "until": at(131)});
        let added =
            add_item(&app, &menu, &v, json!({"label": "A", "url": "/a", "badge": badge})).await;
        assert_eq!(added.status_code(), StatusCode::CREATED, "{}", added.json());
        // (giây trôi qua, badge đang hiện, `Cache-Control`). Số giây tới mốc trừ một giây.
        for (forward, shown, cache) in [
            (0, false, "public, max-age=0, s-maxage=30"),
            (30, false, "public, max-age=0, s-maxage=0"),
            (1, true, "public, max-age=0, s-maxage=60, stale-while-revalidate=39"),
            (100, false, "public, max-age=0, s-maxage=60, stale-while-revalidate=300"),
        ] {
            app.clock().advance(Duration::from_secs(forward));
            let answer = app.get(URI).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
            let badge = &answer.json()["data"]["items"][0]["badge"];
            assert_eq!(badge.is_object(), shown, "sau {forward} giây: {badge}");
            assert_eq!(answer.header("cache-control"), cache, "sau {forward} giây");
        }
    })
    .await
    .unwrap();
}
