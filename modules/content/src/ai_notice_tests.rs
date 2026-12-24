//! Test thông báo nhãn AI ngoài endpoint công khai C12a: feed Atom (`feed.rs`) và xem trước bản nháp
//! (`/public/preview`). Chạy trên SQLite và PostgreSQL như mọi test của module.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::feed::{AI_NAMESPACE, AI_SCHEME};
use crate::public_tests::{PUBLISHER, act, entry, put, send};
use crate::sitemap_tests::assert_well_escaped;

const ADA: u128 = 0xada;
const SECRET: &str = "test-only-preview-secret-not-real-0123456789";

/// `ada` có mọi quyền của `content` và được sửa cài đặt theo khách; xem trước bật.
async fn app(test: &TestDatabase) -> TestApp {
    let mut permissions = PUBLISHER.to_vec();
    permissions.push("kernel.settings.manage");
    TestApp::builder(test)
        .user("ada", ADA, &permissions)
        .setting("APP_CONTENT_PREVIEW_SECRET", SECRET)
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

/// Người (`ada`) đặt nhãn AI cho bản nháp của mục `id`.
async fn label(app: &TestApp, id: &str, label: &str) {
    put(app, &format!("/api/v1/content/entries/{id}/ai"), json!({"label": label})).await;
}

async fn feed(app: &TestApp, locale: &str) -> String {
    let uri = format!("/api/v1/content/public/feed.xml?locale={locale}");
    let answer = app.get(&uri).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.text()
}

/// Phần `<entry>…</entry>` của bài có tiêu đề bắt đầu bằng `title` (đã thoát).
fn entry_of<'a>(xml: &'a str, title: &str) -> &'a str {
    xml.split("<entry>")
        .find(|part| part.contains(&format!("<title type=\"text\">{title}")))
        .unwrap_or_else(|| panic!("không thấy bài {title}: {xml}"))
}

/// Feed: bài `ai_generated` có `<category>` nhãn AI (scheme riêng, chữ thông báo), phần tử `ai:disclosure` như endpoint
/// công khai và tóm tắt mở đầu bằng chữ thông báo; `ai_assisted` có nhãn nhưng không bắt thông báo (tóm tắt giữ
/// nguyên); bài không nhãn không có gì. Dữ liệu độc trong tiêu đề / tóm tắt cạnh chữ thông báo vẫn được thoát; feed
/// tiếng Anh dùng chữ tiếng Anh.
#[tokio::test]
async fn feed_mang_nhan_ai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        set(&app, "content.site_url", "https://example.com").await;
        let poison = "]]><script>alert('x')</script> &amp; \"q\" \u{1}";
        let body = json!({"kind": "post", "locale": "vi", "title": format!("AI {poison}"), "slug": "ai",
            "excerpt": format!("E {poison}")});
        let (status, created) = send(&app, "/api/v1/content/entries", body).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let generated = created["data"]["id"].as_str().unwrap().to_owned();
        label(&app, &generated, "ai_generated").await;
        act(&app, &generated, "publish").await;
        let assisted = entry(&app, "post", "vi", "Hỗ trợ", "ho-tro").await;
        label(&app, &assisted, "ai_assisted").await;
        act(&app, &assisted, "publish").await;
        let plain = entry(&app, "post", "vi", "Người viết", "nguoi-viet").await;
        act(&app, &plain, "publish").await;
        // Bài AI không có tóm tắt: vẫn có `<summary>` chỉ gồm chữ thông báo.
        let bare = send(
            &app,
            "/api/v1/content/entries",
            json!({"kind": "post", "locale": "vi", "title": "Trống", "slug": "trong"}),
        )
        .await
        .1["data"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        label(&app, &bare, "ai_generated").await;
        act(&app, &bare, "publish").await;

        let xml = feed(&app, "vi").await;
        assert_well_escaped(&xml);
        assert!(xml.contains(&format!("xmlns:ai=\"{AI_NAMESPACE}\"")), "{xml}");

        let part = entry_of(&xml, "AI ]]&gt;&lt;script&gt;");
        assert!(
            part.contains(&format!(
                "<category scheme=\"{AI_SCHEME}\" term=\"ai_generated\" label=\"Nội dung do AI tạo\"/>"
            )),
            "{part}"
        );
        assert!(
            part.contains(
                "<ai:disclosure label=\"ai_generated\" reviewed=\"true\" notice_required=\"true\"/>"
            ),
            "{part}"
        );
        assert!(
            part.contains("<summary type=\"text\">Nội dung do AI tạo. E ]]&gt;&lt;script&gt;"),
            "{part}"
        );

        let part = entry_of(&xml, "Hỗ trợ");
        assert!(
            part.contains(&format!(
                "<category scheme=\"{AI_SCHEME}\" term=\"ai_assisted\" label=\"Nội dung có AI hỗ trợ\"/>"
            )),
            "{part}"
        );
        assert!(
            part.contains(
                "<ai:disclosure label=\"ai_assisted\" reviewed=\"true\" notice_required=\"false\"/>"
            ),
            "{part}"
        );
        assert!(part.contains("<summary type=\"text\">Tóm tắt Hỗ trợ</summary>"), "{part}");

        let part = entry_of(&xml, "Người viết");
        assert!(!part.contains("ai:disclosure") && !part.contains(AI_SCHEME), "{part}");
        assert!(part.contains("<summary type=\"text\">Tóm tắt Người viết</summary>"), "{part}");

        let part = entry_of(&xml, "Trống");
        assert!(part.contains("<summary type=\"text\">Nội dung do AI tạo</summary>"), "{part}");

        // Feed tiếng Anh: chữ thông báo tiếng Anh.
        let english = entry(&app, "post", "en", "English", "english").await;
        label(&app, &english, "ai_generated").await;
        act(&app, &english, "publish").await;
        let xml = feed(&app, "en").await;
        let part = entry_of(&xml, "English");
        assert!(part.contains("label=\"AI-generated content\""), "{part}");
        assert!(part.contains("<summary type=\"text\">AI-generated content. Tóm tắt English"), "{part}");
    })
    .await
    .unwrap();
}

/// Xem trước bản nháp mang `ai` như endpoint công khai (`reviewed` luôn `false`: chưa ai đăng bản nháp); bản nháp không
/// nhãn: `label` `null`.
#[tokio::test]
async fn xem_truoc_mang_nhan_ai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let open = async |id: &str| -> Value {
            let uri = format!("/api/v1/content/entries/{id}/preview-token");
            let answer = app.post(&uri).token("ada").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            let token = answer.json()["data"]["token"].as_str().unwrap().to_owned();
            let uri = format!("/api/v1/content/public/preview?token={token}");
            let answer = app.get(&uri).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            answer.json()["data"]["ai"].clone()
        };
        let draft = entry(&app, "post", "vi", "Nháp AI", "nhap-ai").await;
        assert_eq!(
            open(&draft).await,
            json!({"label": null, "reviewed": false, "notice_required": false})
        );
        label(&app, &draft, "ai_generated").await;
        assert_eq!(
            open(&draft).await,
            json!({"label": "ai_generated", "reviewed": false, "notice_required": true})
        );
        label(&app, &draft, "ai_assisted").await;
        assert_eq!(
            open(&draft).await,
            json!({"label": "ai_assisted", "reviewed": false, "notice_required": false})
        );
    })
    .await
    .unwrap();
}
