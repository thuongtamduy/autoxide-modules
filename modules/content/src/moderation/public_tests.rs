//! Trạng thái công khai mà bộ quét nhận được là điều website đang hiện.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::{TestApp, TestDatabase};
use moderation::api::testing::Sources;
use moderation::api::{Record, Want};
use serde_json::json;
use uuid::Uuid;

use crate::images_tests::image;
use crate::org_tests::{ALL, id, made};

async fn load(app: &TestApp, kind: &str, id: &str) -> Record {
    let sources = app.api::<Sources>().unwrap();
    let module = kind.split('.').next().unwrap();
    let source = sources.0.iter().find(|source| source.module() == module).unwrap();
    let ids = [Uuid::try_parse(id).unwrap()];
    let found = source.load(&app.default_tenant(), kind, &ids, Want::TextsAndPictures).await;
    found.unwrap().remove(0)
}

#[tokio::test]
async fn banner_theo_ngay_hien() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .module(crate::module())
            .module(::moderation::module())
            .build()
            .await
            .unwrap();
        made(&app, "/placements", "ada", json!({"key": "home.hero", "name": "Đầu trang"})).await;
        let day = Duration::from_days(1);
        let (past, later) = (Timestamp::now() - day, Timestamp::now() + day);
        for (starts, ends, enabled, expected) in [
            (None, None, true, true),
            (Some(past), Some(later), true, true),
            (Some(later), None, true, false),
            (Some(past - day), Some(past), true, false),
            (None, None, false, false),
        ] {
            let banner = json!({"title": "Khuyến mãi", "starts_at": starts, "ends_at": ends, "enabled": enabled});
            let banner = made(&app, "/placements/home.hero/banners", "ada", banner).await;
            let found = load(&app, "content.banner", &id(&banner)).await.public;
            assert_eq!(found, expected, "{starts:?} {ends:?} {enabled}");
        }
    })
    .await
    .unwrap();
}

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", 0xada, &ALL)
        .user("sam", 0x5a3, &["kernel.settings.manage"])
        .module(crate::module())
        .module(::moderation::module())
        .build()
        .await
        .unwrap()
}

/// Trang của chuyên mục, thẻ chỉ mở khi có bài đang đăng trong cây con, tính riêng từng ngôn ngữ.
#[tokio::test]
async fn chuyen_muc_theo_bai_dang_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let both = |vi: &str, en: &str| json!([{"locale": "vi", "name": vi}, {"locale": "en", "name": en}]);
        let parent = json!({"kind": "category", "translations": both("Cha", "Parent")});
        let parent = id(&made(&app, "/terms", "ada", parent).await);
        let child = json!({"kind": "category", "translations": both("Con", "Child"), "parent_id": parent});
        let child = id(&made(&app, "/terms", "ada", child).await);
        let tag = json!({"kind": "tag", "translations": both("Thẻ", "Tag")});
        let tag = id(&made(&app, "/terms", "ada", tag).await);
        let post = json!({"kind": "post", "locale": "vi", "title": "Bài"});
        let post = id(&made(&app, "/entries", "ada", post).await);
        let uri = format!("/api/v1/content/entries/{post}/terms");
        let body = json!({"term_ids": [child, tag]});
        let put = app.put(&uri).token("ada").header("if-match", "*").json(body);
        let answer = put.send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
        let told = async |term: &str| {
            let found = load(&app, "content.term", term).await;
            let of = |locale: &str| {
                found.texts.iter().any(|text| text.locale.as_deref() == Some(locale) && text.public)
            };
            (found.public, of("vi"), of("en"))
        };
        for term in [&parent, &child, &tag] {
            assert_eq!(told(term).await, (false, false, false));
        }
        let act = async |what: &str| {
            let uri = format!("/api/v1/content/entries/{post}/{what}");
            let answer = app.post(&uri).token("ada").header("if-match", "*").send().await.unwrap();
            assert!(answer.status_code().is_success(), "{}", answer.text());
        };
        act("publish").await;
        for term in [&parent, &child, &tag] {
            assert_eq!(told(term).await, (true, true, false));
        }
        act("unpublish").await;
        assert_eq!(told(&parent).await, (false, false, false));
    })
    .await
    .unwrap();
}

/// Khách chỉ còn bật tiếng Việt.
async fn only_vietnamese(app: &TestApp, name: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let answer = app.put(&uri).token("sam").json(json!({"value": "vi"})).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
}

/// Ngôn ngữ khách đã tắt thì website không phục vụ, dù chữ còn đó.
#[tokio::test]
async fn ngon_ngu_da_tat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = json!({"kind": "post", "locale": "en", "title": "Post"});
        let post = id(&made(&app, "/entries", "ada", post).await);
        let uri = format!("/api/v1/content/entries/{post}/publish");
        let answer = app.post(&uri).token("ada").header("if-match", "*").send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
        made(&app, "/placements", "ada", json!({"key": "home.hero", "name": "Đầu trang"})).await;
        let banner = json!({"title": "Sale", "locale": "en"});
        let banner = id(&made(&app, "/placements/home.hero/banners", "ada", banner).await);
        let both = async || {
            (
                load(&app, "content.entry", &post).await.public,
                load(&app, "content.banner", &banner).await.public,
            )
        };
        assert_eq!(both().await, (true, true));
        only_vietnamese(&app, "content.locales").await;
        assert_eq!(both().await, (false, false));
    })
    .await
    .unwrap();
}

/// Ảnh chia sẻ của chuyên mục đi theo ngôn ngữ của nó, như chữ.
#[tokio::test]
async fn anh_cua_ngon_ngu_da_tat() {
    TestDatabase::run(async |test| {
        let mut permissions = ALL.to_vec();
        permissions.extend(["files.upload", "files.share_permanent"]);
        let app = TestApp::builder(test)
            .user("ada", 0xada, &permissions)
            .user("sam", 0x5a3, &["kernel.settings.manage"])
            .publish_users()
            .module(autoxide_files::module())
            .module(crate::module())
            .module(::moderation::module())
            .build()
            .await
            .unwrap();
        let names = json!([{"locale": "vi", "name": "Mẹo"}, {"locale": "en", "name": "Tips"}]);
        let term = json!({"kind": "tag", "translations": names});
        let term = id(&made(&app, "/terms", "ada", term).await);
        for locale in ["vi", "en"] {
            let file = image(&app, &format!("{locale}.png")).await;
            put(&app, &format!("/terms/{term}/seo/{locale}"), json!({"og_file_id": file})).await;
            let post = json!({"kind": "post", "locale": locale, "title": locale});
            let post = id(&made(&app, "/entries", "ada", post).await);
            put(&app, &format!("/entries/{post}/terms"), json!({"term_ids": [term]})).await;
            let uri = format!("/api/v1/content/entries/{post}/publish");
            let answer = app.post(&uri).token("ada").header("if-match", "*").send().await.unwrap();
            assert!(answer.status_code().is_success(), "{}", answer.text());
        }
        let shown = async || {
            let found = load(&app, "content.term", &term).await.pictures;
            (found.len(), found.iter().filter(|picture| picture.public).count())
        };
        assert_eq!(shown().await, (2, 2));
        only_vietnamese(&app, "content.locales").await;
        assert_eq!(shown().await, (2, 1));
    })
    .await
    .unwrap();
}

async fn put(app: &TestApp, uri: &str, body: serde_json::Value) {
    let put = app.put(&format!("/api/v1/content{uri}")).token("ada").header("if-match", "*");
    let answer = put.json(body).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
}
