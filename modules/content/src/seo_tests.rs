//! Test SEO và ảnh đại diện (`seo.rs`, `seo_http.rs`) qua REST và MCP thật, với module `files` thật của core: ảnh phải
//! có, cùng khách, người gọi xem được, là ảnh; gắn / gỡ file theo bản nháp và bản đã đăng; `canonical_url` kiểm chặt;
//! cách ly khách. Chạy trên SQLite và PostgreSQL như mọi test của module.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_files::api::{Attachments, Files, RecordKey};
use autoxide_kernel::event::{Delivered, EventHandler as _, Outbox};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};

use crate::seo::SeoService;

const WRITER: [&str; 7] = [
    "content.read",
    "content.write",
    "content.delete",
    "content.publish",
    "files.upload",
    "files.share",
    "files.share_permanent",
];
const ADA: u128 = 0xada;
const EVE: u128 = 0xe7e;
const CAM: u128 = 0xca3;
const BOB: u128 = 0xb0b;

/// Ảnh PNG 1×1 thật (module `files` đọc chữ ký đầu file).
pub(crate) const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

/// `ada`, `eve`: viết, đăng, tải file lên; `cam`: viết bài nhưng không tải file; `bob`: chỉ đọc. Module `files` khởi
/// động trước `content` (như server: `content` khai `depends_on files`).
pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &WRITER)
        .user("eve", EVE, &WRITER)
        .user("cam", CAM, &["content.read", "content.write"])
        .user("bob", BOB, &["content.read"])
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

/// Tải một ảnh PNG lên rồi công khai nó (đăng bài đòi vậy, `images.rs`); trả id.
async fn public_png(app: &TestApp, name: &str) -> String {
    let id = upload(app, "ada", name, "image/png", PNG).await;
    let uri = format!("/api/v1/files/{id}/public");
    let answer = app.put(&uri).token("ada").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    id
}

/// Tạo bài nháp; trả id và `ETag`.
pub(crate) async fn new_post(app: &TestApp, token: &str, title: &str) -> (String, String) {
    let body = json!({"kind": "post", "locale": "vi", "title": title});
    let answer = app.post("/api/v1/content/entries").token(token).json(body).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    let data = &answer.json()["data"];
    (data["id"].as_str().unwrap().to_owned(), format!("\"{}\"", data["version"].as_str().unwrap()))
}

pub(crate) async fn get_seo(app: &TestApp, token: &str, id: &str) -> (StatusCode, Value, String) {
    let answer =
        app.get(&format!("/api/v1/content/entries/{id}/seo")).token(token).send().await.unwrap();
    let etag = if answer.status_code() == StatusCode::OK {
        answer.header("etag").to_owned()
    } else {
        String::new()
    };
    (answer.status_code(), answer.json(), etag)
}

pub(crate) async fn put_seo(
    app: &TestApp,
    token: &str,
    id: &str,
    if_match: &str,
    body: Value,
) -> (StatusCode, Value, String) {
    let mut request = app.put(&format!("/api/v1/content/entries/{id}/seo")).token(token).json(body);
    if !if_match.is_empty() {
        request = request.header("if-match", if_match);
    }
    let answer = request.send().await.unwrap();
    let etag = if answer.status_code() == StatusCode::OK {
        answer.header("etag").to_owned()
    } else {
        String::new()
    };
    (answer.status_code(), answer.json(), etag)
}

/// Đăng / gỡ bài với phiên bản `etag`; trả `ETag` mới.
async fn act(app: &TestApp, id: &str, action: &str, etag: &str) -> String {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/{action}"))
        .token("ada")
        .header("if-match", etag)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{action}: {}", answer.json());
    answer.header("etag").to_owned()
}

/// Mã lỗi của từng trường trong một response 422, dạng `trường:mã`.
fn field_codes(problem: &Value) -> Vec<String> {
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

/// Id các file đang gắn vào bài `id` (đọc qua `Attachments` của `files`).
pub(crate) async fn attached(app: &TestApp, tenant: &TenantContext, id: &str) -> BTreeSet<String> {
    let attachments = app.api::<dyn Attachments>().unwrap();
    let record = RecordKey::new("content.entry_seo", id).unwrap();
    let page =
        attachments.list(tenant, &record, &PageRequest::first(100, Order::Asc)).await.unwrap();
    page.data.into_iter().map(|file| file.id.to_string()).collect()
}

pub(crate) fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

/// Bộ đối chiếu liên kết như module dựng ở `start`, để gửi event tay (test không chạy bộ phát event).
fn seo_handler(app: &TestApp) -> SeoService {
    SeoService::new(
        Outbox::standalone("content", crate::seo::events()),
        app.api::<dyn Files>(),
        app.api::<dyn Attachments>(),
    )
}

async fn deliver(app: &TestApp, tenant: &TenantContext, name: &str, id: &str) {
    let event = Delivered::new(tenant.clone(), "content", name, json!({}))
        .subject(Some(format!("content.entry:{id}")));
    seo_handler(app).handle(&event).await.unwrap();
}

/// SEO theo bản: sửa nháp không đổi bản đã đăng tới khi đăng lại; gỡ bài bỏ bản đã đăng.
#[tokio::test]
async fn seo_nhap_va_da_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, etag) = new_post(&app, "ada", "Đà Lạt").await;
        let image = public_png(&app, "hoa.png").await;

        let (status, read, read_etag) = get_seo(&app, "bob", &id).await;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert_eq!(read_etag, etag);
        assert_eq!(read["data"]["draft"]["meta_title"], "");
        assert_eq!(read["data"]["draft"]["og_file_id"], Value::Null);
        assert_eq!(read["data"]["published"], Value::Null);

        let body = json!({
            "meta_title": "  Đà Lạt mùa hoa  ",
            "meta_description": "Mùa dã quỳ",
            "canonical_url": "/du-lich/đà-lạt",
            "noindex": true,
            "og_file_id": image,
            "featured_file_id": image,
        });
        let (status, saved, etag) = put_seo(&app, "ada", &id, &etag, body).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let draft = &saved["data"]["draft"];
        assert_eq!(draft["meta_title"], "Đà Lạt mùa hoa");
        assert_eq!(draft["canonical_url"], "/du-lich/%C4%91%C3%A0-l%E1%BA%A1t");
        assert_eq!(
            (draft["noindex"].as_bool(), draft["og_file_id"].as_str()),
            (Some(true), Some(image.as_str()))
        );
        assert_eq!(saved["data"]["published"], Value::Null);
        assert_eq!(
            saved["data"]["version"].as_str().map(|v| format!("\"{v}\"")),
            Some(etag.clone())
        );

        // Gửi lại y hệt: không đổi phiên bản.
        let same = json!({"meta_title": "Đà Lạt mùa hoa", "meta_description": "Mùa dã quỳ",
            "canonical_url": "/du-lich/%C4%91%C3%A0-l%E1%BA%A1t", "noindex": true,
            "og_file_id": image, "featured_file_id": image});
        let (status, _, unchanged) = put_seo(&app, "ada", &id, &etag, same).await;
        assert_eq!((status, unchanged.as_str()), (StatusCode::OK, etag.as_str()));

        let etag = act(&app, &id, "publish", &etag).await;
        let (_, read, _) = get_seo(&app, "bob", &id).await;
        assert_eq!(read["data"]["published"], read["data"]["draft"]);

        // Sửa nháp của bài đang đăng: bản đã đăng giữ cũ, bài có thay đổi chưa đăng.
        let (status, saved, etag) =
            put_seo(&app, "ada", &id, &etag, json!({"meta_title": "Mới"})).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["data"]["draft"]["meta_title"], "Mới");
        assert_eq!(saved["data"]["draft"]["og_file_id"], Value::Null);
        assert_eq!(saved["data"]["published"]["meta_title"], "Đà Lạt mùa hoa");
        let entry =
            app.get(&format!("/api/v1/content/entries/{id}")).token("bob").send().await.unwrap();
        assert_eq!(entry.json()["data"]["has_unpublished_changes"], true);

        let etag = act(&app, &id, "publish", &etag).await;
        let (_, read, _) = get_seo(&app, "bob", &id).await;
        assert_eq!(read["data"]["published"]["meta_title"], "Mới");
        act(&app, &id, "unpublish", &etag).await;
        let (_, read, _) = get_seo(&app, "bob", &id).await;
        assert_eq!(read["data"]["published"], Value::Null);
        assert_eq!(read["data"]["draft"]["meta_title"], "Mới");
    })
    .await
    .unwrap();
}

/// Ảnh không có, của người khác (người gọi không được xem), không phải ảnh raster: lỗi đầu vào theo từng trường, không
/// ghi gì. Người không tải file được vẫn sửa chữ khi giữ nguyên ảnh đang có.
#[tokio::test]
async fn anh_khong_hop_le_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Bài").await;
        let mine = upload(&app, "ada", "a.png", "image/png", PNG).await;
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
        for (og, featured, expected) in [
            (&missing, &mine, vec!["og_file_id:not_found"]),
            (&eves, &mine, vec!["og_file_id:not_found"]),
            (&text, &svg, vec!["og_file_id:not_image", "featured_file_id:not_image"]),
        ] {
            let body = json!({"og_file_id": og, "featured_file_id": featured});
            let (status, problem, _) = put_seo(&app, "ada", &id, &etag, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(field_codes(&problem), expected);
        }
        // Không lỗi nào để lại liên kết hay dữ liệu.
        assert_eq!(attached(&app, &tenant, &id).await, BTreeSet::new());
        let (_, read, read_etag) = get_seo(&app, "bob", &id).await;
        assert_eq!(
            (read["data"]["draft"]["og_file_id"].clone(), read_etag),
            (Value::Null, etag.clone())
        );

        // `cam` không có quyền nào của `files`: không đặt được ảnh (luật xem file của `files`, lỗi của nó).
        let (status, problem, _) =
            put_seo(&app, "cam", &id, &etag, json!({"og_file_id": mine})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert_eq!(problem["code"], "permission_denied");

        let (status, _, etag) = put_seo(&app, "ada", &id, &etag, json!({"og_file_id": mine})).await;
        assert_eq!(status, StatusCode::OK);
        // Ảnh đang có không kiểm lại: `cam` sửa chữ, giữ ảnh của `ada`.
        let body = json!({"meta_title": "Của Cam", "og_file_id": mine});
        let (status, saved, _) = put_seo(&app, "cam", &id, &etag, body).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["data"]["draft"]["og_file_id"], mine.as_str());
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&mine]));
    })
    .await
    .unwrap();
}

/// Gắn ảnh khi đặt, gỡ khi bản nháp lẫn bản đã đăng không còn dùng: đổi ảnh, đăng lại, xoá bài.
#[tokio::test]
async fn gan_va_go_file_theo_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Bài").await;
        let [a, b, c, d] = [
            public_png(&app, "a.png").await,
            public_png(&app, "b.png").await,
            public_png(&app, "c.png").await,
            public_png(&app, "d.png").await,
        ];

        let (status, _, etag) =
            put_seo(&app, "ada", &id, &etag, json!({"og_file_id": a, "featured_file_id": b})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&a, &b]));

        // Đổi ảnh: ảnh cũ không còn dùng được gỡ ngay.
        let (status, _, etag) = put_seo(&app, "ada", &id, &etag, json!({"og_file_id": c})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&c]));

        // Đăng với `c`, rồi đổi nháp sang `d`: `c` vẫn gắn vì bản đã đăng còn dùng.
        let etag = act(&app, &id, "publish", &etag).await;
        let (status, _, etag) = put_seo(&app, "ada", &id, &etag, json!({"og_file_id": d})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&c, &d]));

        // Đăng lại: bản đã đăng thôi dùng `c`; event đăng gỡ nó (nhận hai lần cũng không sao).
        act(&app, &id, "publish", &etag).await;
        deliver(&app, &tenant, "content.entry_published", &id).await;
        deliver(&app, &tenant, "content.entry_published", &id).await;
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&d]));

        // Xoá bài: SEO đi cùng, event xoá gỡ mọi liên kết.
        let removed = app
            .delete(&format!("/api/v1/content/entries/{id}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
        deliver(&app, &tenant, "content.entry_deleted", &id).await;
        assert_eq!(attached(&app, &tenant, &id).await, BTreeSet::new());
        let (status, _, _) = get_seo(&app, "ada", &id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// `canonical_url` chỉ nhận đường dẫn `/…` hay `http(s)://host…`, cùng bộ kiểm với đích chuyển hướng; chữ SEO giới hạn
/// độ dài và chặn ký tự điều khiển / vô hình. Mọi lỗi báo một lần.
#[tokio::test]
async fn canonical_va_chu_xau_bi_chan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, etag) = new_post(&app, "ada", "Bài").await;
        for bad in [
            "javascript:alert(1)",
            "data:text/html,x",
            "//evil.example/a",
            "https://site.example@evil.example/",
            "/a b",
            "/a\\b",
            "/a\u{202E}b",
            "https://site.example/&#47;x",
            "ftp://site.example/",
            "du-lich",
        ] {
            let (status, problem, _) =
                put_seo(&app, "ada", &id, &etag, json!({"canonical_url": bad})).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {problem}");
            assert_eq!(field_codes(&problem), ["canonical_url:format"], "{bad}");
        }
        let long = format!("/{}", "a".repeat(2100));
        let body = json!({"canonical_url": long, "meta_title": "x".repeat(301),
            "meta_description": "a\u{200B}b"});
        let (status, problem, _) = put_seo(&app, "ada", &id, &etag, body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let mut codes = field_codes(&problem);
        codes.sort();
        assert_eq!(codes, ["canonical_url:length", "meta_description:format", "meta_title:length"]);

        let body = json!({"canonical_url": "HTTPS://Site.Example/bai-viet?a=1&b=2"});
        let (status, saved, _) = put_seo(&app, "ada", &id, &etag, body).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(
            saved["data"]["draft"]["canonical_url"],
            "https://site.example/bai-viet?a=1&b=2"
        );
    })
    .await
    .unwrap();
}

/// Quyền và `If-Match`: chỉ đọc thì 403; thiếu `If-Match` 428; phiên bản cũ 412; không có bài 404.
#[tokio::test]
async fn quyen_va_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, etag) = new_post(&app, "ada", "Bài").await;
        let (status, _, _) = put_seo(&app, "bob", &id, &etag, json!({"meta_title": "x"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = put_seo(&app, "ada", &id, "", json!({"meta_title": "x"})).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        let (status, _, _) = put_seo(&app, "ada", &id, &etag, json!({"meta_title": "x"})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = put_seo(&app, "ada", &id, &etag, json!({"meta_title": "y"})).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, _, _) = put_seo(&app, "ada", &id, "*", json!({"meta_title": "y"})).await;
        assert_eq!(status, StatusCode::OK);
        let missing = uuid::Uuid::now_v7().to_string();
        let (status, problem, _) = put_seo(&app, "ada", &missing, "*", json!({})).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("content.entry_not_found"))
        );
        let (status, _, _) = put_seo(&app, "ada", &id, "*", json!({"unknown": 1})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Gỡ bài / lưu trữ bỏ bản SEO đã đăng; ảnh chỉ bản đã đăng dùng được gỡ khi event tới, ảnh của nháp giữ nguyên.
#[tokio::test]
async fn go_va_luu_tru_go_anh_cua_ban_da_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        for action in ["unpublish", "archive"] {
            let (id, etag) = new_post(&app, "ada", &format!("Bài {action}")).await;
            let old = public_png(&app, "old.png").await;
            let new = public_png(&app, "new.png").await;
            let (_, _, etag) = put_seo(&app, "ada", &id, &etag, json!({"og_file_id": old})).await;
            let etag = act(&app, &id, "publish", &etag).await;
            let (status, _, etag) =
                put_seo(&app, "ada", &id, &etag, json!({"featured_file_id": new})).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(attached(&app, &tenant, &id).await, set(&[&old, &new]), "{action}");

            act(&app, &id, action, &etag).await;
            let (_, read, _) = get_seo(&app, "bob", &id).await;
            assert_eq!(read["data"]["published"], Value::Null, "{action}");
            assert_eq!(read["data"]["draft"]["featured_file_id"], new.as_str(), "{action}");
            let event = format!("content.entry_{action}d");
            let event = event.replace("unpublishd", "unpublished");
            deliver(&app, &tenant, &event, &id).await;
            assert_eq!(attached(&app, &tenant, &id).await, set(&[&new]), "{action}");
        }
    })
    .await
    .unwrap();
}

/// Hai người cùng đặt ảnh mới từ một phiên bản: một người thắng (người kia 412), và chỉ ảnh của người thắng còn gắn —
/// ảnh người thua đã gắn trước khi ghi được gỡ; đối chiếu lại bằng event cũng không đổi gì.
#[tokio::test]
async fn dat_anh_dong_thoi_chi_giu_anh_nguoi_thang() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Bài").await;
        let mine = upload(&app, "ada", "a.png", "image/png", PNG).await;
        let eves = upload(&app, "eve", "e.png", "image/png", PNG).await;
        let (first, second) = tokio::join!(
            put_seo(&app, "ada", &id, &etag, json!({"og_file_id": mine})),
            put_seo(&app, "eve", &id, &etag, json!({"og_file_id": eves})),
        );
        let mut statuses = [first.0, second.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::PRECONDITION_FAILED]);
        let winner = if first.0 == StatusCode::OK { &mine } else { &eves };
        let (_, read, _) = get_seo(&app, "bob", &id).await;
        assert_eq!(read["data"]["draft"]["og_file_id"], winner.as_str());
        assert_eq!(attached(&app, &tenant, &id).await, set(&[winner]));
        deliver(&app, &tenant, "content.entry_seo_changed", &id).await;
        assert_eq!(attached(&app, &tenant, &id).await, set(&[winner]));
    })
    .await
    .unwrap();
}

/// Hai người cùng sửa SEO từ một phiên bản: đúng một người thành công, người kia 412.
#[tokio::test]
async fn sua_dong_thoi_mot_nguoi_thang() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let (id, etag) = new_post(&app, "ada", "Bài").await;
        let (first, second) = tokio::join!(
            put_seo(&app, "ada", &id, &etag, json!({"meta_title": "Một"})),
            put_seo(&app, "eve", &id, &etag, json!({"meta_title": "Hai"})),
        );
        let mut statuses = [first.0, second.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::PRECONDITION_FAILED]);
        let winner = if first.0 == StatusCode::OK { "Một" } else { "Hai" };
        let (_, read, _) = get_seo(&app, "bob", &id).await;
        assert_eq!(read["data"]["draft"]["meta_title"], winner);
    })
    .await
    .unwrap();
}

/// Tool MCP đọc / ghi SEO: cùng service và permission với REST; tool ghi bắt buộc `version`.
#[tokio::test]
async fn tool_doc_ghi_seo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, _) = new_post(&app, "ada", "Bài").await;
        let image = upload(&app, "ada", "a.png", "image/png", PNG).await;
        let ada = app.mcp("ada").await.unwrap();
        let bob = app.mcp("bob").await.unwrap();

        let read = ada.call_tool(tool("content.get_entry_seo", json!({"id": id}))).await.unwrap();
        assert_ne!(read.is_error, Some(true), "{read:?}");
        let read = read.structured_content.clone().unwrap_or_else(|| panic!("{read:?}"));
        let version =
            read["data"]["version"].as_str().unwrap_or_else(|| panic!("{read}")).to_owned();
        let args =
            json!({"id": id, "version": version, "meta_title": "Từ agent", "og_file_id": image});
        let saved = ada.call_tool(tool("content.set_entry_seo", args)).await.unwrap();
        assert_ne!(saved.is_error, Some(true), "{saved:?}");
        let saved = saved.structured_content.unwrap();
        assert_eq!(saved["data"]["draft"]["meta_title"], "Từ agent");
        assert_ne!(saved["data"]["version"], version);

        // Phiên bản cũ: `precondition_failed`; thiếu `version`: lỗi đầu vào.
        let stale = ada
            .call_tool(tool("content.set_entry_seo", json!({"id": id, "version": version})))
            .await
            .unwrap();
        assert_eq!(stale.is_error, Some(true));
        let missing = ada.call_tool(tool("content.set_entry_seo", json!({"id": id}))).await;
        assert!(missing.map(|result| result.is_error == Some(true)).unwrap_or(true));

        // Người chỉ đọc không thấy tool ghi.
        let names: Vec<String> = bob
            .list_all_tools()
            .await
            .unwrap()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        assert!(names.contains(&"content.get_entry_seo".to_owned()));
        assert!(!names.contains(&"content.set_entry_seo".to_owned()));
    })
    .await
    .unwrap();
}

/// Hai khách: SEO và ảnh của khách này không đọc / sửa / dùng được từ khách kia.
#[tokio::test]
async fn khach_khong_thay_seo_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &WRITER)
            .user_in("own", "token-own", ADA, &WRITER)
            .module(autoxide_files::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("token-shared", "token-own"), ("token-own", "token-shared")] {
            let marker = format!("LEAK-SEO-{owner}");
            let (id, etag) = new_post(&app, owner, "Bài").await;
            let image = upload(&app, owner, "a.png", "image/png", PNG).await;
            let body = json!({"meta_title": marker, "og_file_id": image});
            let (status, saved, _) = put_seo(&app, owner, &id, &etag, body).await;
            assert_eq!(status, StatusCode::OK, "{saved}");

            let leaks = leak_check(&app, other, &marker, &[("id", id.clone())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let (status, _, _) = get_seo(&app, other, &id).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let (status, _, _) = put_seo(&app, other, &id, "*", json!({"meta_title": "x"})).await;
            assert_eq!(status, StatusCode::NOT_FOUND);

            // Ảnh của khách kia: như file không có.
            let (theirs, their_etag) = new_post(&app, other, "Bài khác").await;
            let (status, problem, _) =
                put_seo(&app, other, &theirs, &their_etag, json!({"og_file_id": image})).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(field_codes(&problem), ["og_file_id:not_found"]);
        }
    })
    .await
    .unwrap();
}

/// Không có module `files` (chương trình rút gọn): đặt ảnh bị từ chối rõ ràng (503), phần chữ vẫn chạy.
#[tokio::test]
async fn thieu_module_files() {
    TestDatabase::run(async |test| {
        let app = crate::tests::app(test).await;
        let created = crate::tests::create(
            &app,
            "ada",
            json!({"kind": "post", "locale": "vi", "title": "Bài"}),
        )
        .await;
        let id = created.1["data"]["id"].as_str().unwrap().to_owned();
        let image = uuid::Uuid::now_v7();
        let (status, problem, _) =
            put_seo(&app, "ada", &id, "*", json!({"og_file_id": image})).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("content.files_unavailable"))
        );
        let (status, _, _) = put_seo(&app, "ada", &id, "*", json!({"meta_title": "Chỉ chữ"})).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}
