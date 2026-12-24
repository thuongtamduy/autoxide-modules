//! Test vị trí hiển thị và banner phía quản trị (`placements*.rs`, `banners.rs`, `banners_http.rs`) qua REST và MCP
//! thật, với module `files` thật của core: quyền, `If-Match`, chữ / link độc bị chặn, ảnh phải có / xem được / là ảnh,
//! gắn / gỡ file, sắp lại đồng thời. Endpoint công khai, khung giờ, cache, số truy vấn và cách ly khách ở
//! `banners_public_tests.rs`. Chạy trên SQLite và PostgreSQL như mọi test của module.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

const MANAGER: [&str; 3] = ["content.read", "content.placements.manage", "files.upload"];
const ADA: u128 = 0xada;
const EVE: u128 = 0xe7e;
const CAM: u128 = 0xca3;
const BOB: u128 = 0xb0b;
const DAN: u128 = 0xda7;

/// Ảnh PNG 1×1 thật (module `files` đọc chữ ký đầu file).
pub(crate) const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

/// `ada`, `eve`: quản lý vị trí / banner, tải file lên; `cam`: quản lý vị trí nhưng không có quyền nào của `files`;
/// `bob`: chỉ đọc; `dan`: viết bài nhưng không quản lý vị trí.
pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &MANAGER)
        .user("eve", EVE, &MANAGER)
        .user("cam", CAM, &["content.read", "content.placements.manage"])
        .user("bob", BOB, &["content.read"])
        .user("dan", DAN, &["content.read", "content.write", "content.manage"])
        .module(autoxide_files::module())
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Tải một file lên qua luồng của `files` (bắt đầu → gửi phần → hoàn tất); trả id.
pub(crate) async fn upload(
    app: &TestApp,
    token: &str,
    name: &str,
    content_type: &str,
    content: &[u8],
) -> String {
    let start = json!({"name": name, "content_type": content_type, "size": content.len()});
    let answer = app.post("/api/v1/files/uploads").token(token).json(start).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
    let parts =
        app.get(&format!("/api/v1/files/uploads/{id}/parts")).token(token).send().await.unwrap();
    let mut at = 0usize;
    for part in parts.json()["data"].as_array().unwrap() {
        let size = usize::try_from(part["size"].as_u64().unwrap()).unwrap();
        let url = part["target"]["url"].as_str().unwrap();
        let sent = app.put(url).bytes(content[at..at + size].to_vec()).send().await.unwrap();
        assert_eq!(sent.status_code(), StatusCode::OK);
        at += size;
    }
    let done = app
        .post(&format!("/api/v1/files/uploads/{id}/complete"))
        .token(token)
        .send()
        .await
        .unwrap();
    assert_eq!(done.status_code(), StatusCode::OK, "{}", done.json());
    done.json()["data"]["file"]["id"].as_str().unwrap().to_owned()
}

/// Gửi một request có thân (và `If-Match` nếu không rỗng); trả (mã, thân, `ETag`).
pub(crate) async fn call(
    app: &TestApp,
    method: &str,
    token: &str,
    uri: &str,
    if_match: &str,
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let mut request = match method {
        "POST" => app.post(uri),
        "PUT" => app.put(uri),
        "DELETE" => app.delete(uri),
        _ => app.get(uri),
    }
    .token(token);
    if !if_match.is_empty() {
        request = request.header("if-match", if_match);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let etag = answer.header("etag").to_owned();
    let status = answer.status_code();
    let body = if status == StatusCode::NO_CONTENT { Value::Null } else { answer.json() };
    (status, body, etag)
}

/// Tạo vị trí `key` bằng `ada`; trả `ETag`.
pub(crate) async fn placement(app: &TestApp, token: &str, key: &str, name: &str) -> String {
    let (status, body, _) = call(
        app,
        "POST",
        token,
        "/api/v1/content/placements",
        "",
        Some(json!({"key": key, "name": name})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    format!("\"{}\"", body["data"]["version"].as_str().unwrap())
}

/// Tạo banner ở vị trí `key`; trả id.
pub(crate) async fn banner(app: &TestApp, token: &str, key: &str, body: Value) -> String {
    let uri = format!("/api/v1/content/placements/{key}/banners");
    let (status, created, _) = call(app, "POST", token, &uri, "", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// Mã lỗi của từng trường trong một response 422, dạng `trường:mã`.
pub(crate) fn field_codes(problem: &Value) -> Vec<String> {
    problem["errors"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|error| {
            format!(
                "{}:{}",
                error["field"].as_str().unwrap_or(""),
                error["code"].as_str().unwrap_or("")
            )
        })
        .collect()
}

/// Id các file đang gắn vào banner `id`.
pub(crate) async fn attached(app: &TestApp, tenant: &TenantContext, id: &str) -> BTreeSet<String> {
    let attachments = app.api::<dyn Attachments>().unwrap();
    let record = RecordKey::new("content.banner", id).unwrap();
    let page =
        attachments.list(tenant, &record, &PageRequest::first(100, Order::Asc)).await.unwrap();
    page.data.into_iter().map(|file| file.id.to_string()).collect()
}

pub(crate) fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

/// Vị trí: tạo / đọc / đổi tên / xoá, quyền riêng `content.placements.manage`, `If-Match`, khoá trùng / sai dạng, xoá
/// vị trí còn banner bị chặn.
#[tokio::test]
async fn vi_tri_crud_quyen_va_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"key": "home.hero", "name": "Ảnh lớn trang chủ"});
        for token in ["bob", "dan"] {
            let (status, problem, _) =
                call(&app, "POST", token, "/api/v1/content/placements", "", Some(body.clone()))
                    .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{token}: {problem}");
        }
        let etag = placement(&app, "ada", "home.hero", "Ảnh lớn trang chủ").await;
        let (status, problem, _) =
            call(&app, "POST", "eve", "/api/v1/content/placements", "", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("content.placement_exists"))
        );
        for (key, name, expected) in [
            ("Home", "Tên", vec!["key:format"]),
            ("home..hero", "Tên", vec!["key:format"]),
            ("home", "  ", vec!["name:length"]),
            ("home", "a\u{202E}b", vec!["name:format"]),
        ] {
            let (status, problem, _) = call(
                &app,
                "POST",
                "ada",
                "/api/v1/content/placements",
                "",
                Some(json!({"key": key, "name": name})),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{key}: {problem}");
            assert_eq!(field_codes(&problem), expected, "{key}");
        }

        let uri = "/api/v1/content/placements/home.hero";
        let (status, read, read_etag) = call(&app, "GET", "bob", uri, "", None).await;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert_eq!(
            (read["data"]["name"].as_str(), read_etag.as_str()),
            (Some("Ảnh lớn trang chủ"), etag.as_str())
        );
        let (status, list, _) =
            call(&app, "GET", "bob", "/api/v1/content/placements", "", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["data"].as_array().map(Vec::len), Some(1));

        // Đổi tên: chỉ người quản lý, bắt buộc `If-Match`, phiên bản cũ 412.
        let rename = json!({"name": "Banner đầu trang"});
        let (status, _, _) = call(&app, "PUT", "bob", uri, &etag, Some(rename.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = call(&app, "PUT", "ada", uri, "", Some(rename.clone())).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        let (status, renamed, new_etag) =
            call(&app, "PUT", "ada", uri, &etag, Some(rename.clone())).await;
        assert_eq!(status, StatusCode::OK, "{renamed}");
        assert_eq!(
            (renamed["data"]["key"].as_str(), renamed["data"]["name"].as_str()),
            (Some("home.hero"), Some("Banner đầu trang"))
        );
        assert_ne!(new_etag, etag);
        let (status, _, _) = call(&app, "PUT", "ada", uri, &etag, Some(rename.clone())).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        // Gửi lại đúng tên cũ: không đổi phiên bản.
        let (status, _, same) = call(&app, "PUT", "ada", uri, &new_etag, Some(rename)).await;
        assert_eq!((status, same.as_str()), (StatusCode::OK, new_etag.as_str()));

        // Còn banner thì không xoá được; xoá banner rồi xoá vị trí.
        let id = banner(&app, "ada", "home.hero", json!({"title": "Một"})).await;
        let (status, problem, _) = call(&app, "DELETE", "ada", uri, "*", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("content.placement_in_use"))
        );
        let (status, _, _) =
            call(&app, "DELETE", "ada", &format!("/api/v1/content/banners/{id}"), "*", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, _) = call(&app, "DELETE", "ada", uri, &etag, None).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, _, _) = call(&app, "DELETE", "ada", uri, &new_etag, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, problem, _) = call(&app, "GET", "bob", uri, "", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("content.placement_not_found"))
        );
    })
    .await
    .unwrap();
}

/// Banner: tạo / đọc / thay / xoá; chữ có ký tự điều khiển / vô hình và link độc (`javascript:`, `//host`, `user@`,
/// khoảng trắng, thực thể HTML) bị từ chối; link được chuẩn hoá ASCII; khung giờ ngược bị từ chối; ngôn ngữ chưa bật
/// 400; người chỉ đọc không ghi được.
#[tokio::test]
async fn banner_crud_va_du_lieu_doc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        placement(&app, "ada", "home.hero", "Trang chủ").await;
        let create = "/api/v1/content/placements/home.hero/banners";
        let (status, _, _) =
            call(&app, "POST", "bob", create, "", Some(json!({"title": "X"}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, problem, _) = call(
            &app,
            "POST",
            "ada",
            "/api/v1/content/placements/khong-co/banners",
            "",
            Some(json!({"title": "X"})),
        )
        .await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::NOT_FOUND, Some("content.placement_not_found")));

        for (body, expected) in [
            (json!({"title": ""}), vec!["title:length"]),
            (json!({"title": "Giảm\u{200B}giá"}), vec!["title:format"]),
            (json!({"title": "Giảm\ngiá"}), vec!["title:format"]),
            (json!({"title": "A", "subtitle": "x\u{2066}y"}), vec!["subtitle:format"]),
            (json!({"title": "A", "subtitle": "x".repeat(501)}), vec!["subtitle:length"]),
            (json!({"title": "A", "link_url": "javascript:alert(1)"}), vec!["link_url:format"]),
            (json!({"title": "A", "link_url": "//evil.example.com"}), vec!["link_url:format"]),
            (json!({"title": "A", "link_url": "https://user@evil.example.com/"}), vec!["link_url:format"]),
            (json!({"title": "A", "link_url": "/a b"}), vec!["link_url:format"]),
            (json!({"title": "A", "link_url": "/a&quot;b"}), vec!["link_url:format"]),
            (json!({"title": "A", "link_url": "data:text/html,x"}), vec!["link_url:format"]),
            (
                json!({"title": "A", "starts_at": "2030-01-02T00:00:00Z", "ends_at": "2030-01-01T00:00:00Z"}),
                vec!["ends_at:after_start"],
            ),
            (json!({"title": "A", "locale": "VI_vn"}), vec!["locale:format"]),
        ] {
            let (status, problem, _) = call(&app, "POST", "ada", create, "", Some(body.clone())).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {problem}");
            assert_eq!(field_codes(&problem), expected, "{body}");
        }
        let (status, problem, _) =
            call(&app, "POST", "ada", create, "", Some(json!({"title": "A", "locale": "fr"}))).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::BAD_REQUEST, Some("content.locale_not_allowed")));
        // Không ghi gì.
        let (_, list, _) = call(&app, "GET", "bob", create, "", None).await;
        assert_eq!(list["data"].as_array().map(Vec::len), Some(0));

        let body = json!({
            "title": "  Giảm giá mùa hè  ",
            "subtitle": "Đến hết tháng 7",
            "link_url": "/khuyến-mãi?từ=banner",
            "starts_at": "2030-01-01T00:00:00.123456Z",
        });
        let (status, created, _) = call(&app, "POST", "ada", create, "", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let data = &created["data"];
        assert_eq!(data["title"], "Giảm giá mùa hè");
        assert_eq!(data["locale"], "vi");
        assert_eq!(data["link_url"], "/khuy%E1%BA%BFn-m%C3%A3i?t%E1%BB%AB=banner");
        assert_eq!(data["starts_at"], "2030-01-01T00:00:00Z");
        assert_eq!((data["enabled"].as_bool(), data["showing_now"].as_bool()), (Some(true), Some(false)));
        let id = data["id"].as_str().unwrap().to_owned();
        let uri = format!("/api/v1/content/banners/{id}");
        let (status, read, etag) = call(&app, "GET", "bob", &uri, "", None).await;
        assert_eq!(status, StatusCode::OK, "{read}");

        // Thay cả nội dung: trường bỏ trống bị xoá; `If-Match` bắt buộc; phiên bản cũ 412.
        let replace = json!({"title": "Mới", "link_url": "https://Shop.Example.com/sale"});
        let (status, _, _) = call(&app, "PUT", "ada", &uri, "", Some(replace.clone())).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        let (status, _, _) = call(&app, "PUT", "bob", &uri, &etag, Some(replace.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, saved, new_etag) = call(&app, "PUT", "ada", &uri, &etag, Some(replace.clone())).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["data"]["link_url"], "https://shop.example.com/sale");
        assert_eq!(saved["data"]["subtitle"], "");
        assert_eq!(saved["data"]["starts_at"], Value::Null);
        assert_eq!(saved["data"]["showing_now"], true);
        let (status, _, _) = call(&app, "PUT", "ada", &uri, &etag, Some(replace.clone())).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, _, same) = call(&app, "PUT", "ada", &uri, &new_etag, Some(replace)).await;
        assert_eq!((status, same.as_str()), (StatusCode::OK, new_etag.as_str()));

        let (status, _, _) = call(&app, "DELETE", "ada", &uri, "", None).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        let (status, _, _) = call(&app, "DELETE", "ada", &uri, &etag, None).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, _, _) = call(&app, "DELETE", "ada", &uri, &new_etag, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, problem, _) = call(&app, "GET", "bob", &uri, "", None).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::NOT_FOUND, Some("content.banner_not_found")));
    })
    .await
    .unwrap();
}

/// Ảnh banner: không có / của người khác / không phải ảnh raster → 422; người không có quyền `files` → 403 của `files`;
/// ảnh hợp lệ được gắn vào banner, đổi ảnh gỡ ảnh cũ, xoá banner gỡ hết. Ảnh đang có không kiểm lại khi sửa chữ.
#[tokio::test]
async fn anh_banner_kiem_gan_va_go() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        placement(&app, "ada", "home.hero", "Trang chủ").await;
        let create = "/api/v1/content/placements/home.hero/banners";
        let mine = upload(&app, "ada", "a.png", "image/png", PNG).await;
        let other = upload(&app, "ada", "b.png", "image/png", PNG).await;
        let eves = upload(&app, "eve", "e.png", "image/png", PNG).await;
        let text = upload(&app, "ada", "a.txt", "text/plain", b"hello").await;
        let svg = upload(
            &app,
            "ada",
            "a.svg",
            "image/svg+xml",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        )
        .await;
        let missing = uuid::Uuid::now_v7().to_string();
        for (image, expected) in [
            (&missing, "image_file_id:not_found"),
            (&eves, "image_file_id:not_found"),
            (&text, "image_file_id:not_image"),
            (&svg, "image_file_id:not_image"),
        ] {
            let body = json!({"title": "A", "image_file_id": image});
            let (status, problem, _) = call(&app, "POST", "ada", create, "", Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(field_codes(&problem), vec![expected]);
        }
        let (status, problem, _) = call(
            &app,
            "POST",
            "cam",
            create,
            "",
            Some(json!({"title": "A", "image_file_id": mine})),
        )
        .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("permission_denied"))
        );
        let (_, list, _) = call(&app, "GET", "bob", create, "", None).await;
        assert_eq!(list["data"].as_array().map(Vec::len), Some(0));

        let id =
            banner(&app, "ada", "home.hero", json!({"title": "A", "image_file_id": mine})).await;
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&mine]));
        let uri = format!("/api/v1/content/banners/{id}");
        // `cam` sửa chữ, giữ ảnh của `ada`: không kiểm lại ảnh.
        let body = json!({"title": "Của Cam", "image_file_id": mine});
        let (status, saved, _) = call(&app, "PUT", "cam", &uri, "*", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["data"]["image_file_id"], mine.as_str());
        // Đổi ảnh: ảnh cũ gỡ ngay.
        let body = json!({"title": "B", "image_file_id": other});
        let (status, _, _) = call(&app, "PUT", "ada", &uri, "*", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&other]));
        // Bỏ ảnh: gỡ hết.
        let (status, _, _) = call(&app, "PUT", "ada", &uri, "*", Some(json!({"title": "C"}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(attached(&app, &tenant, &id).await, BTreeSet::new());
        let (status, _, _) =
            call(&app, "PUT", "ada", &uri, "*", Some(json!({"title": "D", "image_file_id": mine})))
                .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&mine]));
        let (status, _, _) = call(&app, "DELETE", "ada", &uri, "*", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(attached(&app, &tenant, &id).await, BTreeSet::new());
    })
    .await
    .unwrap();
}

/// Thứ tự: banner mới xếp cuối ngôn ngữ của nó; sắp lại cần đủ danh sách của ngôn ngữ (thiếu / thừa 409, trùng 422);
/// hai người sắp lại cùng lúc từ một phiên bản vị trí thì đúng một người thắng, người kia 412.
#[tokio::test]
async fn sap_lai_thu_tu_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let etag = placement(&app, "ada", "home.hero", "Trang chủ").await;
        let [a, b, c] = [
            banner(&app, "ada", "home.hero", json!({"title": "A"})).await,
            banner(&app, "ada", "home.hero", json!({"title": "B"})).await,
            banner(&app, "ada", "home.hero", json!({"title": "C"})).await,
        ];
        let english = banner(&app, "ada", "home.hero", json!({"title": "E", "locale": "en"})).await;
        let order = "/api/v1/content/placements/home.hero/order";
        let send = async |token: &str, if_match: &str, ids: &[&String]| {
            call(
                &app,
                "PUT",
                token,
                order,
                if_match,
                Some(json!({"locale": "vi", "banner_ids": ids})),
            )
            .await
        };
        let (status, _, _) = send("bob", &etag, &[&c, &b, &a]).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = send("ada", "", &[&c, &b, &a]).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        for ids in [vec![&a, &b], vec![&a, &b, &c, &english]] {
            let (status, problem, _) = send("ada", &etag, &ids).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (StatusCode::CONFLICT, Some("content.banner_order_mismatch"))
            );
        }
        let (status, problem, _) = send("ada", &etag, &[&a, &a, &b, &c]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(field_codes(&problem), vec!["banner_ids:duplicate"]);
        // Đúng thứ tự sẵn: không đổi phiên bản vị trí.
        let (status, same, same_etag) = send("ada", &etag, &[&a, &b, &c]).await;
        assert_eq!((status, same_etag.as_str()), (StatusCode::OK, etag.as_str()), "{same}");

        let (ada_order, eve_order) = ([&c, &b, &a], [&b, &a, &c]);
        let (first, second) =
            tokio::join!(send("ada", &etag, &ada_order), send("eve", &etag, &eve_order));
        let mut statuses = [first.0, second.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::PRECONDITION_FAILED]);
        let (winner, response) = if first.0 == StatusCode::OK {
            (vec![&c, &b, &a], first.1)
        } else {
            (vec![&b, &a, &c], second.1)
        };
        let returned: Vec<&str> = response["data"]["banners"]
            .as_array()
            .unwrap()
            .iter()
            .map(|banner| banner["id"].as_str().unwrap())
            .collect();
        assert_eq!(returned, winner.iter().map(|id| id.as_str()).collect::<Vec<_>>());
        // Đọc lại: thứ tự theo `position` đúng người thắng; banner `en` không đổi.
        let (_, list, _) = call(
            &app,
            "GET",
            "bob",
            "/api/v1/content/placements/home.hero/banners?locale=vi",
            "",
            None,
        )
        .await;
        let mut rows: Vec<(i64, String)> = list["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["position"].as_i64().unwrap(), row["id"].as_str().unwrap().to_owned()))
            .collect();
        rows.sort();
        let ordered: Vec<String> = rows.into_iter().map(|(_, id)| id).collect();
        assert_eq!(ordered, winner.iter().map(|id| (*id).clone()).collect::<Vec<_>>());
        // Banner mới xếp cuối.
        let d = banner(&app, "ada", "home.hero", json!({"title": "D"})).await;
        let (_, read, _) =
            call(&app, "GET", "bob", &format!("/api/v1/content/banners/{d}"), "", None).await;
        let last = read["data"]["position"].as_i64().unwrap();
        assert!(
            list["data"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["position"].as_i64().unwrap() < last)
        );
    })
    .await
    .unwrap();
}

/// Tool MCP: cùng service và permission với REST; tool ghi bắt buộc `version`; người chỉ đọc không thấy tool ghi.
#[tokio::test]
async fn tool_vi_tri_va_banner() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let bob = app.mcp("bob").await.unwrap();
        let run = async |name: &str, args: Value| {
            let result = ada.call_tool(tool(name, args)).await.unwrap();
            assert_ne!(result.is_error, Some(true), "{name}: {result:?}");
            let shown = format!("{result:?}");
            result.structured_content.unwrap_or_else(|| panic!("{name}: {shown}"))
        };
        let created =
            run("content.create_placement", json!({"key": "sidebar", "name": "Cột bên"})).await;
        let version = created["data"]["version"].as_str().unwrap().to_owned();
        let one = run(
            "content.create_banner",
            json!({"key": "sidebar", "title": "Một", "link_url": "/a"}),
        )
        .await;
        let two = run("content.create_banner", json!({"key": "sidebar", "title": "Hai"})).await;
        let ids = [two["data"]["id"].as_str().unwrap(), one["data"]["id"].as_str().unwrap()];
        let ordered = run(
            "content.reorder_banners",
            json!({"key": "sidebar", "version": version, "locale": "vi", "banner_ids": ids}),
        )
        .await;
        assert_eq!(ordered["data"]["banners"][0]["title"], "Hai");
        let stale = ada
            .call_tool(tool(
                "content.reorder_banners",
                json!({"key": "sidebar", "version": version, "locale": "vi", "banner_ids": ids}),
            ))
            .await
            .unwrap();
        assert_eq!(stale.is_error, Some(true));
        let listed = run("content.list_banners", json!({"key": "sidebar"})).await;
        assert_eq!(listed["data"].as_array().map(Vec::len), Some(2));
        let banner_version = one["data"]["version"].as_str().unwrap();
        let updated = run(
            "content.update_banner",
            json!({"id": ids[1], "version": banner_version, "title": "Một mới", "enabled": false}),
        )
        .await;
        assert_eq!(
            (updated["data"]["title"].as_str(), updated["data"]["enabled"].as_bool()),
            (Some("Một mới"), Some(false))
        );
        let missing = ada.call_tool(tool("content.delete_banner", json!({"id": ids[1]}))).await;
        assert!(missing.map(|result| result.is_error == Some(true)).unwrap_or(true));
        run("content.delete_banner", json!({"id": ids[1], "version": "*"})).await;
        let read = run("content.get_placement", json!({"key": "sidebar"})).await;
        assert_eq!(read["data"]["name"], "Cột bên");

        let names: Vec<String> = bob
            .list_all_tools()
            .await
            .unwrap()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        for name in [
            "content.list_placements",
            "content.get_placement",
            "content.list_banners",
            "content.get_banner",
        ] {
            assert!(names.contains(&name.to_owned()), "{name}");
        }
        for name in [
            "content.create_placement",
            "content.rename_placement",
            "content.delete_placement",
            "content.create_banner",
            "content.update_banner",
            "content.delete_banner",
            "content.reorder_banners",
        ] {
            assert!(!names.contains(&name.to_owned()), "{name}");
        }
    })
    .await
    .unwrap();
}

/// Gỡ file hỏng lúc xoá / sửa (lỗi thoáng qua của `files`): event `content.banner_deleted` / `_updated` của chính module
/// (gửi lại khi handler lỗi) đối chiếu lại và gỡ liên kết thừa; chạy lại vô hại.
#[tokio::test]
async fn event_doi_chieu_lai_lien_ket_file() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        placement(&app, "ada", "home.hero", "Trang chủ").await;
        let kept = upload(&app, "ada", "a.png", "image/png", PNG).await;
        let stray = upload(&app, "ada", "b.png", "image/png", PNG).await;
        let id =
            banner(&app, "ada", "home.hero", json!({"title": "A", "image_file_id": kept})).await;
        let service = crate::banners::BannerService::new(
            autoxide_kernel::event::Outbox::standalone("content", crate::banners_events::events()),
            crate::config::LocaleResolver::new(crate::config::Config::default(), None),
            crate::record_images::RecordImages::new(
                crate::banners_images::RECORD_KIND,
                app.api::<dyn autoxide_files::api::Files>(),
                app.api::<dyn Attachments>(),
            ),
        );
        // Liên kết thừa như khi lần gỡ ngay sau lệnh sửa hỏng.
        let attachments = app.api::<dyn Attachments>().unwrap();
        let ada = autoxide_kernel::access::Principal::new(
            uuid::Uuid::from_u128(ADA),
            vec!["files.upload".to_owned()],
        );
        let record = RecordKey::new("content.banner", &id).unwrap();
        attachments
            .attach(&tenant, &ada, &record, uuid::Uuid::parse_str(&stray).unwrap())
            .await
            .unwrap();
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&kept, &stray]));
        let deliver = async |name: &str| {
            let event =
                autoxide_kernel::event::Delivered::new(tenant.clone(), "content", name, json!({}))
                    .subject(Some(format!("content.banner:{id}")));
            autoxide_kernel::event::EventHandler::handle(&service, &event).await.unwrap();
        };
        deliver("content.banner_updated").await;
        deliver("content.banner_updated").await;
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&kept]));
        // Banner đã xoá mà liên kết còn: event xoá gỡ hết.
        let (status, _, _) =
            call(&app, "DELETE", "ada", &format!("/api/v1/content/banners/{id}"), "*", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        attachments
            .attach(&tenant, &ada, &record, uuid::Uuid::parse_str(&kept).unwrap())
            .await
            .unwrap();
        deliver("content.banner_deleted").await;
        assert_eq!(attached(&app, &tenant, &id).await, BTreeSet::new());
    })
    .await
    .unwrap();
}
