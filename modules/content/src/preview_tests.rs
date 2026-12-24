//! Test xem trước bản nháp bằng token: phát token, đọc nháp không đăng nhập, header chống lưu / chống lập chỉ mục,
//! token sửa / hết hạn / của khách khác / của bài đã xoá bị từ chối, tính năng tắt khi thiếu secret. Chạy trên SQLite
//! và PostgreSQL như mọi test của module.

use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse, leak_check};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tests::create;

/// Secret giả chỉ dùng trong test (đủ 32 ký tự).
const SECRET: &str = "test-only-preview-secret-not-real-0123456789";
const EDITOR: [&str; 4] = ["content.read", "content.write", "content.delete", "content.publish"];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;

/// `ada` sửa được bài; `bob` chỉ đọc. Có secret thì tính năng bật.
async fn app(test: &TestDatabase, secret: Option<&str>) -> TestApp {
    let mut builder = TestApp::builder(test)
        .user("ada", ADA, &EDITOR)
        .user("bob", BOB, &["content.read"])
        .module(crate::module());
    if let Some(secret) = secret {
        builder = builder.setting("APP_CONTENT_PREVIEW_SECRET", secret);
    }
    builder.build().await.unwrap()
}

async fn new_draft(app: &TestApp, token: &str, title: &str) -> (String, String) {
    let (status, created) =
        create(app, token, json!({"kind": "post", "locale": "vi", "title": title})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let data = &created["data"];
    (data["id"].as_str().unwrap().to_owned(), format!("\"{}\"", data["version"].as_str().unwrap()))
}

async fn ask_token(app: &TestApp, token: &str, id: &str) -> TestResponse {
    app.post(&format!("/api/v1/content/entries/{id}/preview-token"))
        .token(token)
        .send()
        .await
        .unwrap()
}

/// Đọc bản nháp bằng token, KHÔNG đăng nhập; `tenant`: header `Autoxide-Tenant` (chế độ nhiều khách).
async fn open(app: &TestApp, preview: &str, tenant: Option<&str>) -> TestResponse {
    let mut request = app.get(&format!("/api/v1/content/public/preview?token={preview}"));
    if let Some(tenant) = tenant {
        request = request.header("autoxide-tenant", tenant);
    }
    request.send().await.unwrap()
}

fn code(answer: &TestResponse) -> String {
    answer.json()["code"].as_str().unwrap_or_default().to_owned()
}

#[tokio::test]
async fn nguoi_sua_bai_xin_token_va_nguoi_ngoai_doc_duoc_ban_nhap() {
    TestDatabase::run(async |test| {
        let app = app(test, Some(SECRET)).await;
        let (id, etag) = new_draft(&app, "ada", "Bản nháp bí mật").await;

        let before = Timestamp::now();
        let answer = ask_token(&app, "ada", &id).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.header("cache-control"), "no-store");
        let data = answer.json()["data"].clone();
        let preview = data["token"].as_str().unwrap().to_owned();
        let expires: Timestamp = serde_json::from_value(data["expires_at"].clone()).unwrap();
        // Mặc định 10 phút.
        let seconds = expires.as_unix_seconds() - before.as_unix_seconds();
        assert!((599..=601).contains(&seconds), "{seconds}");

        let answer = open(&app, &preview, None).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.header("cache-control"), "no-store");
        assert_eq!(answer.header("x-robots-tag"), "noindex");
        let body = answer.json();
        assert_eq!(body["data"]["id"], id);
        assert_eq!(body["data"]["title"], "Bản nháp bí mật");
        assert_eq!(body["data"]["status"], "draft");
        // Chỉ nội dung: không lộ người tạo.
        assert!(body["data"].get("created_by").is_none(), "{body}");
        assert!(!answer.text().contains(&Uuid::from_u128(ADA).to_string()));

        // Đăng rồi sửa nháp: token cũ vẫn thấy bản NHÁP mới nhất, không phải bản đã đăng.
        let published = app
            .post(&format!("/api/v1/content/entries/{id}/publish"))
            .token("ada")
            .header("if-match", &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(published.status_code(), StatusCode::OK, "{}", published.text());
        let changed = app
            .patch(&format!("/api/v1/content/entries/{id}"))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"title": "Tiêu đề nháp mới"}))
            .send()
            .await
            .unwrap();
        assert_eq!(changed.status_code(), StatusCode::OK, "{}", changed.text());
        let body = open(&app, &preview, None).await.json();
        assert_eq!(body["data"]["title"], "Tiêu đề nháp mới");
        assert_eq!(body["data"]["has_unpublished_changes"], true);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn can_quyen_sua_bai_de_xin_token() {
    TestDatabase::run(async |test| {
        let app = app(test, Some(SECRET)).await;
        let (id, _) = new_draft(&app, "ada", "Bài").await;
        let answer = ask_token(&app, "bob", &id).await;
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN, "{}", answer.text());
        let anonymous =
            app.post(&format!("/api/v1/content/entries/{id}/preview-token")).send().await.unwrap();
        assert_eq!(anonymous.status_code(), StatusCode::UNAUTHORIZED);
        let unknown = ask_token(&app, "ada", &Uuid::now_v7().to_string()).await;
        assert_eq!(unknown.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(code(&unknown), "content.entry_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn token_sua_het_han_hay_bai_da_xoa_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test, Some(SECRET)).await;
        let (id, _) = new_draft(&app, "ada", "Bài sắp xoá").await;
        let preview =
            ask_token(&app, "ada", &id).await.json()["data"]["token"].as_str().unwrap().to_owned();

        // Đổi một ký tự ở phần dữ liệu (ID / hạn) và ở phần chữ ký.
        for index in [0, 40, preview.len() - 1] {
            let mut changed = preview.clone().into_bytes();
            changed[index] = if changed[index] == b'0' { b'1' } else { b'0' };
            let changed = String::from_utf8(changed).unwrap();
            let answer = open(&app, &changed, None).await;
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{index}");
            assert_eq!(code(&answer), "content.preview_token_invalid");
            assert_eq!(answer.header("cache-control"), "no-store");
            assert_eq!(answer.header("x-robots-tag"), "noindex");
            // Câu lỗi vẫn là Problem Details đã dịch theo `Accept-Language` như mọi lỗi khác.
            assert!(answer.json()["detail"].is_string() || answer.json()["title"].is_string());
        }
        for broken in ["", "abc", "not.a.token"] {
            let answer = open(&app, broken, None).await;
            assert_eq!(code(&answer), "content.preview_token_invalid", "{broken}");
        }
        // Thiếu hẳn `token`: lỗi query cũng giữ header của route.
        let missing = app.get("/api/v1/content/public/preview").send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(missing.header("cache-control"), "no-store");
        assert_eq!(missing.header("x-robots-tag"), "noindex");

        // Token đúng secret, đúng khách nhưng đã hết hạn (ký thẳng với hạn ở quá khứ).
        let tenant = app.default_tenant().id();
        let past = Timestamp::now().as_unix_seconds() - 1;
        let expired =
            crate::preview::sign(SECRET.as_bytes(), tenant, Uuid::parse_str(&id).unwrap(), past)
                .unwrap();
        let answer = open(&app, &expired, None).await;
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(code(&answer), "content.preview_token_invalid");

        // Bài bị xoá: token còn hạn cũng thôi mở được, cùng một lỗi.
        assert_eq!(open(&app, &preview, None).await.status_code(), StatusCode::OK);
        let deleted = app
            .delete(&format!("/api/v1/content/entries/{id}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT, "{}", deleted.text());
        let answer = open(&app, &preview, None).await;
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(code(&answer), "content.preview_token_invalid");
    })
    .await
    .unwrap();
}

/// Token ký bằng secret khác (server đổi secret): bị từ chối.
#[tokio::test]
async fn doi_secret_thi_token_cu_het_dung() {
    TestDatabase::run(async |test| {
        let app = app(test, Some(SECRET)).await;
        let (id, _) = new_draft(&app, "ada", "Bài").await;
        let tenant = app.default_tenant().id();
        let later = Timestamp::now().as_unix_seconds() + 600;
        let other = crate::preview::sign(
            b"another-test-only-secret-0123456789abcdef",
            tenant,
            Uuid::parse_str(&id).unwrap(),
            later,
        )
        .unwrap();
        let answer = open(&app, &other, None).await;
        assert_eq!(code(&answer), "content.preview_token_invalid");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thieu_secret_thi_tinh_nang_tat() {
    TestDatabase::run(async |test| {
        let app = app(test, None).await;
        let (id, _) = new_draft(&app, "ada", "Bài").await;
        let answer = ask_token(&app, "ada", &id).await;
        assert_eq!(answer.status_code(), StatusCode::SERVICE_UNAVAILABLE, "{}", answer.text());
        assert_eq!(code(&answer), "content.preview_disabled");
        assert_eq!(answer.header("cache-control"), "no-store");
        let answer = open(&app, "0".repeat(113).as_str(), None).await;
        assert_eq!(answer.status_code(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(code(&answer), "content.preview_disabled");
        assert_eq!(answer.header("cache-control"), "no-store");
        assert_eq!(answer.header("x-robots-tag"), "noindex");
    })
    .await
    .unwrap();
}

/// Hai khách (một khách chung database, một khách database riêng): token của khách này gửi tới khách kia bị từ chối
/// như token sai; route đọc của khách kia không lộ bài.
#[tokio::test]
async fn token_cua_khach_nay_khong_mo_duoc_o_khach_kia() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &EDITOR)
            .user_in("own", "token-own", ADA, &EDITOR)
            .setting("APP_CONTENT_PREVIEW_SECRET", SECRET)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("shared", "own"), ("own", "shared")] {
            let marker = format!("PREVIEW-{owner}");
            let (id, _) = new_draft(&app, &format!("token-{owner}"), &marker).await;
            let answer = ask_token(&app, &format!("token-{owner}"), &id).await;
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            let preview = answer.json()["data"]["token"].as_str().unwrap().to_owned();

            let answer = open(&app, &preview, Some(owner)).await;
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert_eq!(answer.json()["data"]["title"], Value::from(marker.clone()));

            let answer = open(&app, &preview, Some(other)).await;
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.text());
            assert_eq!(code(&answer), "content.preview_token_invalid");
            assert!(!answer.text().contains(&marker));

            // Người của khách kia cũng không xin được token cho bài này.
            let answer = ask_token(&app, &format!("token-{other}"), &id).await;
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
            // Lỗi trước khi vào handler (khách không có) cũng không được lưu, không được lập chỉ mục.
            let nowhere = open(&app, &preview, Some("khong-co")).await;
            assert_eq!(nowhere.status_code(), StatusCode::NOT_FOUND, "{}", nowhere.text());
            assert_eq!(nowhere.header("cache-control"), "no-store");
            assert_eq!(nowhere.header("x-robots-tag"), "noindex");

            let leaks = leak_check(&app, &format!("token-{other}"), &marker, &[("id", id.clone())])
                .await
                .unwrap();
            assert_eq!(leaks, Vec::<String>::new());
        }
    })
    .await
    .unwrap();
}

/// Hạn token theo `APP_CONTENT_PREVIEW_TTL_SECONDS`.
#[tokio::test]
async fn han_token_theo_cau_hinh() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", ADA, &EDITOR)
            .setting("APP_CONTENT_PREVIEW_SECRET", SECRET)
            .setting("APP_CONTENT_PREVIEW_TTL_SECONDS", "120")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (id, _) = new_draft(&app, "ada", "Bài").await;
        let before = Timestamp::now().as_unix_seconds();
        let data = ask_token(&app, "ada", &id).await.json()["data"].clone();
        let expires: Timestamp = serde_json::from_value(data["expires_at"].clone()).unwrap();
        let seconds = expires.as_unix_seconds() - before;
        assert!((119..=121).contains(&seconds), "{seconds}");
    })
    .await
    .unwrap();
}
