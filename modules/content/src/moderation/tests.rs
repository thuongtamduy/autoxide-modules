//! Khai trường cho `moderation`: đủ mọi trường nhập thật, và mọi trường khai là quét đều nạp ra được.

use autoxide_testkit::{TestApp, TestDatabase};
use moderation::api::testing::{load_all, never_loaded, undeclared};
use serde_json::{Value, json};

use super::{Declared, plain};
use crate::images_tests::{app, image, set_public};

async fn ok(app: &TestApp, method: &str, uri: &str, body: Option<Value>) -> Value {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let request = app.request(method, &format!("/api/v1/content{uri}"));
    let mut request = request.token("ada").header("if-match", "*");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
    answer.json()["data"].clone()
}

fn id(data: &Value) -> String {
    data["id"].as_str().unwrap().to_owned()
}

fn body(text: &str, file: &str) -> Value {
    json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": text}]},
        {"type": "image", "attrs": {"fileId": file, "alt": "Ảnh"}},
    ]})
}

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let declared = app.api::<Declared>().unwrap();
        let document = serde_json::to_value(app.openapi()).unwrap();
        assert_eq!(undeclared(&document, "content", &[declared.as_ref()]), Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nap_du_moi_truong_da_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let declared = app.api::<Declared>().unwrap();
        let file = image(&app, "a.png").await;
        set_public(&app, "ada", &file, true).await;
        let post = json!({"kind": "post", "locale": "vi", "title": "Tiêu đề", "excerpt": "Tóm tắt", "body": body("Thân cũ", &file)});
        let post = id(&ok(&app, "POST", "/entries", Some(post)).await);
        let seo = json!({"meta_title": "SEO cũ", "meta_description": "SEO mô tả", "og_file_id": file, "featured_file_id": file});
        ok(&app, "PUT", &format!("/entries/{post}/seo"), Some(seo)).await;
        let term = json!({"kind": "category", "translations": [{"locale": "vi", "name": "Góc bếp", "description": "Mẹo"}]});
        let term = id(&ok(&app, "POST", "/terms", Some(term)).await);
        let seo = json!({"meta_title": "SEO mục", "meta_description": "Mô tả mục", "og_file_id": file});
        ok(&app, "PUT", &format!("/terms/{term}/seo/vi"), Some(seo)).await;
        ok(&app, "POST", "/placements", Some(json!({"key": "home.hero", "name": "Đầu trang"}))).await;
        let banner = json!({"title": "Khuyến mãi", "subtitle": "Tuần này", "image_file_id": file});
        ok(&app, "POST", "/placements/home.hero/banners", Some(banner)).await;

        let tenant = app.default_tenant();
        let all = load_all(declared.as_ref(), &tenant).await.unwrap();
        assert_eq!(never_loaded(declared.as_ref(), &all), Vec::<String>::new());

        // Đang đăng mà bản nháp đã sửa: người đọc vẫn thấy chữ cũ, nên nạp cả hai bản. Đăng lại thì chỉ còn bản mới.
        ok(&app, "POST", &format!("/entries/{post}/publish"), None).await;
        let change = json!({"title": "Tiêu đề mới", "body": body("Thân mới", &file)});
        ok(&app, "PATCH", &format!("/entries/{post}"), Some(change)).await;
        let texts = async |field: &str| -> Vec<String> {
            let all = load_all(declared.as_ref(), &tenant).await.unwrap();
            let texts = all[0].1[0].texts.iter().filter(|text| text.field == field);
            texts.map(|text| text.text.trim().to_owned()).collect()
        };
        assert_eq!(texts("title").await, ["Tiêu đề", "Tiêu đề mới"]);
        assert_eq!(texts("body").await.len(), 2);
        // Chỉ phần người đọc đang thấy là công khai; phần chưa đăng không được ra khỏi máy chủ.
        let all = load_all(declared.as_ref(), &tenant).await.unwrap();
        let of = &all[0].1[0];
        let hidden = of.texts.iter().filter(|text| !text.public).map(|text| text.text.trim());
        assert_eq!(hidden.map(|text| text.lines().next().unwrap()).collect::<Vec<_>>(), ["Tiêu đề mới", "Thân mới"]);
        // Ảnh có ở cả hai bản: công khai.
        assert!(of.public && of.pictures.iter().all(|picture| picture.public));
        // Phần giống nhau của hai bản chỉ kể một lần.
        assert_eq!(texts("excerpt").await, ["Tóm tắt"]);
        assert_eq!(texts("meta_title").await, ["SEO cũ"]);
        ok(&app, "POST", &format!("/entries/{post}/publish"), None).await;
        assert_eq!(texts("title").await, ["Tiêu đề mới"]);
    })
    .await
    .unwrap();
}

#[test]
fn chu_cua_than_bai_theo_khoi() {
    let text = |text: &str| json!({"type": "text", "text": text});
    let paragraph = |inside: Vec<Value>| json!({"type": "paragraph", "content": inside});
    let body = json!({"type": "doc", "content": [
        {"type": "heading", "attrs": {"level": 2}, "content": [text("Đầu")]},
        paragraph(vec![
            text("thu"),
            json!({"type": "text", "marks": [{"type": "bold"}], "text": "ốc lá"}),
            json!({"type": "hardBreak"}),
            text("dòng hai"),
        ]),
        {"type": "bulletList", "content": [
            {"type": "listItem", "content": [paragraph(vec![text("một")])]},
            {"type": "listItem", "content": [paragraph(vec![text("hai")])]},
        ]},
        {"type": "image", "attrs": {"fileId": "x", "alt": "mô tả", "caption": "chú thích"}},
    ]});
    let lines = plain(&body);
    let lines: Vec<&str> = lines.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines, ["Đầu", "thuốc lá", "dòng hai", "một", "hai", "mô tả", "chú thích"]);
}
