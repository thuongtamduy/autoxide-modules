//! Tên chuyên mục / thẻ chỉ nhận ngôn ngữ khách đang bật; chữ cũ ở ngôn ngữ đã tắt không cản việc sửa ngôn ngữ khác. Chạy trên
//! SQLite và PostgreSQL.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::org_tests::{app, call, id};

const REFUSED: (StatusCode, Option<&str>) =
    (StatusCode::BAD_REQUEST, Some("content.locale_not_allowed"));

async fn enable(app: &TestApp, locales: &str) {
    let answer = app
        .put("/api/v1/kernel/settings/content.locales")
        .token("boss")
        .json(json!({"value": locales}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
}

/// Các ngôn ngữ và tên của term, dạng `fr=Voyage,vi=Du lịch`.
fn names(answer: &Value) -> String {
    let texts = answer["data"]["translations"].as_array().unwrap();
    let one = |text: &Value| {
        format!("{}={}", text["locale"].as_str().unwrap(), text["name"].as_str().unwrap())
    };
    texts.iter().map(one).collect::<Vec<_>>().join(",")
}

#[tokio::test]
async fn khong_nhan_ngon_ngu_chua_bat() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let new = |kind: &str, texts: Value| Some(json!({"kind": kind, "translations": texts}));
        for kind in ["category", "tag"] {
            let texts =
                json!([{"locale": "vi", "name": "Du lịch"}, {"locale": "fr", "name": "Voyage"}]);
            let (status, problem) = call(&app, "POST", "/terms", "boss", new(kind, texts)).await;
            assert_eq!((status, problem["code"].as_str()), REFUSED, "{problem}");
        }
        // Mã sai dạng vẫn là lỗi trường, như trước.
        let texts = json!([{"locale": "Tiếng Pháp", "name": "Voyage"}]);
        let (status, problem) = call(&app, "POST", "/terms", "boss", new("tag", texts)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");

        let texts = json!([{"locale": "vi", "name": "Du lịch"}]);
        let (status, made) = call(&app, "POST", "/terms", "boss", new("tag", texts)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let uri = format!("/terms/{}", id(&made["data"]));
        let change = json!({"translations": [
            {"locale": "vi", "name": "Đổi tên"}, {"locale": "fr", "name": "Voyage"}]});
        let (status, problem) = call(&app, "PATCH", &uri, "boss", Some(change)).await;
        assert_eq!((status, problem["code"].as_str()), REFUSED, "{problem}");
        let (_, read) = call(&app, "GET", &uri, "boss", None).await;
        assert_eq!(names(&read), "vi=Du lịch", "bị từ chối thì không ghi gì");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chu_cu_o_ngon_ngu_da_tat_khong_can_viec_sua() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        enable(&app, "vi,en,fr").await;
        let body = json!({"kind": "category", "translations": [
            {"locale": "vi", "name": "Du lịch"}, {"locale": "fr", "name": "Voyage"}]});
        let (status, made) = call(&app, "POST", "/terms", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let uri = format!("/terms/{}", id(&made["data"]));
        enable(&app, "vi,en").await;

        let patch = async |change: Value| call(&app, "PATCH", &uri, "boss", Some(change)).await;
        // Chỉ gửi ngôn ngữ đang sửa.
        let (status, answer) =
            patch(json!({"translations": [{"locale": "vi", "name": "Đi đây đó"}]})).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(names(&answer), "fr=Voyage,vi=Đi đây đó");
        // Giao diện gửi lại nguyên cả danh sách đã đọc, thêm một ngôn ngữ đang bật.
        let mut all = answer["data"]["translations"].clone();
        for text in all.as_array_mut().unwrap() {
            text.as_object_mut()
                .unwrap()
                .retain(|key, _| ["locale", "name", "slug", "description"].contains(&key.as_str()));
        }
        all.as_array_mut().unwrap().push(json!({"locale": "en", "name": "Travel"}));
        let (status, answer) = patch(json!({"translations": all})).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(names(&answer), "en=Travel,fr=Voyage,vi=Đi đây đó");
        // Bỏ được chữ cũ; bỏ rồi thì không thêm lại được.
        let (status, answer) = patch(json!({"remove_locales": ["fr"]})).await;
        assert_eq!((status, names(&answer).as_str()), (StatusCode::OK, "en=Travel,vi=Đi đây đó"));
        let (status, problem) =
            patch(json!({"translations": [{"locale": "fr", "name": "Voyage"}]})).await;
        assert_eq!((status, problem["code"].as_str()), REFUSED, "{problem}");
    })
    .await
    .unwrap();
}
