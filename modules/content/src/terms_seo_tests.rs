//! Test SEO của chuyên mục / thẻ (`terms_seo.rs`) qua REST và MCP thật, với module `files` thật của core: theo ngôn ngữ,
//! `If-Match`, quyền, chữ / link / ảnh bị từ chối, gắn và gỡ ảnh, trang công khai, nhãn AI, sửa đồng thời, phạm vi tổ chức,
//! cách ly khách, số câu SQL. Chạy trên SQLite và PostgreSQL như mọi test của module.

use std::collections::BTreeSet;

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};

use crate::images_tests::{public, publish, set_public};
use crate::org_tests::{self, call, id, made};
use crate::seo_tests::{PNG, new_post, upload};
use crate::support_tests::deliver;

const ADA: u128 = 0xada;
const MANAGER: [&str; 7] = [
    "content.read",
    "content.write",
    "content.manage",
    "content.publish",
    "files.upload",
    "files.share",
    "files.share_permanent",
];

/// `ada`, `eve`: quản lý chuyên mục, tải file; `cam`: viết bài, không quản lý chuyên mục.
async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &MANAGER)
        .user("eve", 0xe7e, &MANAGER)
        .user("cam", 0xca3, &["content.read", "content.write"])
        .publish_users()
        .module(autoxide_files::module())
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Term có tên ở `vi` và `en`, cùng slug; trả id.
async fn term(app: &TestApp, who: &str, kind: &str, slug: &str) -> String {
    let texts = json!([
        {"locale": "vi", "name": format!("Tên {slug}"), "slug": slug},
        {"locale": "en", "name": format!("Name {slug}"), "slug": slug},
    ]);
    id(&made(app, "/terms", who, json!({"kind": kind, "translations": texts})).await)
}

/// Bài viết `vi` đang đăng mang term `term`: trang công khai của term chỉ hiện khi có bài.
async fn live_post(app: &TestApp, who: &str, title: &str, term: &str) {
    let (post, _) = new_post(app, who, title).await;
    let body = Some(json!({"term_ids": [term]}));
    let (status, answer) = call(app, "PUT", &format!("/entries/{post}/terms"), who, body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(publish(app, who, &post).await.0, StatusCode::OK);
}

/// `PUT` SEO của ngôn ngữ `locale`; trả (mã, thân, `ETag`).
async fn put(
    app: &TestApp,
    who: &str,
    id: &str,
    locale: &str,
    if_match: &str,
    body: Value,
) -> (StatusCode, Value, String) {
    let mut request =
        app.put(&format!("/api/v1/content/terms/{id}/seo/{locale}")).token(who).json(body);
    if !if_match.is_empty() {
        request = request.header("if-match", if_match);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json(), answer.header("etag").to_owned())
}

async fn saved(app: &TestApp, id: &str, locale: &str, body: Value) {
    let (status, answer, _) = put(app, "ada", id, locale, "*", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

async fn get(app: &TestApp, who: &str, id: &str) -> Value {
    let (status, answer) = call(app, "GET", &format!("/terms/{id}/seo"), who, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["data"].clone()
}

/// `trường:mã` của từng lỗi trong câu trả lời 422.
fn field_codes(problem: &Value) -> Vec<String> {
    let errors = problem["errors"].as_array().unwrap_or_else(|| panic!("{problem}"));
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    errors.iter().map(|one| format!("{}:{}", text(&one["field"]), text(&one["code"]))).collect()
}

/// File đang gắn vào SEO của term `id`.
async fn attached(app: &TestApp, id: &str) -> BTreeSet<String> {
    let record = RecordKey::new("content.term_seo", id).unwrap();
    let page = PageRequest::first(100, Order::Asc);
    let attachments = app.api::<dyn Attachments>().unwrap();
    let found = attachments.list(&app.default_tenant(), &record, &page).await.unwrap();
    found.data.into_iter().map(|file| file.id.to_string()).collect()
}

fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

#[tokio::test]
async fn dat_theo_ngon_ngu_va_hien_ngay_tren_trang_cong_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for kind in ["category", "tag"] {
            let slug = format!("du-lich-{kind}");
            let id = term(&app, "ada", kind, &slug).await;
            live_post(&app, "ada", &format!("Bài {kind}"), &id).await;
            let page = format!("/terms/{kind}/{slug}?locale=vi");
            let empty = json!({"meta_title": "", "meta_description": "", "canonical_url": "",
                "noindex": false, "og_file_id": null, "og_image_url": null, "og_image": null});
            assert_eq!(public(&app, &page).await["term"]["seo"], empty);
            let before = get(&app, "cam", &id).await;
            assert_eq!(before["translations"][0]["locale"], "en");
            assert_eq!(before["translations"][1]["meta_title"], "");

            let etag = format!("\"{}\"", before["version"].as_str().unwrap());
            let body = json!({"meta_title": "  Kinh nghiệm du lịch ", "meta_description": "Mô tả",
                "canonical_url": "/chuyen-de/đi", "noindex": true});
            let (status, answer, next) = put(&app, "ada", &id, "vi", &etag, body.clone()).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            assert_ne!(next, etag, "SEO là một phần của term: phiên bản đổi");
            assert_eq!(answer["data"]["translations"][1]["meta_title"], "Kinh nghiệm du lịch");
            assert_eq!(answer["data"]["translations"][0]["meta_title"], "", "chỉ một ngôn ngữ");
            let read = get(&app, "cam", &id).await;
            assert_eq!(read, answer["data"]);
            let term = call(&app, "GET", &format!("/terms/{id}"), "ada", None).await.1;
            assert_eq!(term["data"]["version"], read["version"]);

            let shown = public(&app, &page).await["term"]["seo"].clone();
            assert_eq!(shown["meta_title"], "Kinh nghiệm du lịch");
            assert_eq!(shown["canonical_url"], "/chuyen-de/%C4%91i");
            assert_eq!(shown["noindex"], true);

            // Gửi lại y như cũ: phiên bản giữ nguyên. Phiên bản cũ: 412. Thiếu: 428.
            assert_eq!(put(&app, "ada", &id, "vi", &next, body).await.2, next);
            let stale = put(&app, "ada", &id, "vi", &etag, json!({"meta_title": "x"})).await;
            assert_eq!(stale.0, StatusCode::PRECONDITION_FAILED);
            let missing = put(&app, "ada", &id, "vi", "", json!({"meta_title": "x"})).await;
            assert_eq!(missing.0, StatusCode::PRECONDITION_REQUIRED);
            // Sửa tên term không làm mất SEO; trường không gửi thì bị xoá.
            let rename = json!({"translations": [{"locale": "vi", "name": "Tên mới"}]});
            let (status, _) =
                call(&app, "PATCH", &format!("/terms/{id}"), "ada", Some(rename)).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(public(&app, &page).await["term"]["seo"], shown);
            saved(&app, &id, "vi", json!({"meta_title": "Còn mỗi tiêu đề"})).await;
            let shown = public(&app, &page).await["term"]["seo"].clone();
            assert_eq!((&shown["noindex"], &shown["canonical_url"]), (&json!(false), &json!("")));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_choi_quyen_va_gia_tri_sai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = term(&app, "ada", "category", "tin").await;
        let (status, problem, _) = put(&app, "cam", &id, "vi", "*", json!({})).await;
        assert_eq!(
            (status, &problem["code"]),
            (StatusCode::FORBIDDEN, &json!("permission_denied"))
        );
        let body = json!({"meta_title": "a\u{202E}b", "meta_description": "x".repeat(1001),
            "canonical_url": "javascript:alert(1)"});
        let (status, problem, _) = put(&app, "ada", &id, "vi", "*", body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            field_codes(&problem),
            ["meta_title:format", "meta_description:length", "canonical_url:format"]
        );
        // Ngôn ngữ term không có tên; trường của SEO bài viết không có ở đây.
        let (status, problem, _) =
            put(&app, "ada", &id, "fr", "*", json!({"meta_title": "x"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(field_codes(&problem), ["locale:not_found"]);
        let extra = json!({"featured_file_id": null});
        let status = put(&app, "ada", &id, "vi", "*", extra).await.0;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let nobody = uuid::Uuid::now_v7().to_string();
        let (status, problem, _) = put(&app, "ada", &nobody, "vi", "*", json!({})).await;
        assert_eq!(
            (status, &problem["code"]),
            (StatusCode::NOT_FOUND, &json!("content.term_not_found"))
        );
    })
    .await
    .unwrap();
}

/// Ảnh chia sẻ: kiểm như ảnh SEO của bài; gắn theo mọi ngôn ngữ của term, gỡ khi không ngôn ngữ nào còn dùng, khi bỏ ngôn ngữ,
/// khi xoá term. Địa chỉ công khai chỉ có khi file công khai.
#[tokio::test]
async fn anh_chia_se_kiem_gan_va_go() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = term(&app, "ada", "category", "anh").await;
        live_post(&app, "ada", "Có ảnh", &id).await;
        let first = upload(&app, "ada", "a.png", "image/png", PNG).await;
        let second = upload(&app, "ada", "b.png", "image/png", PNG).await;
        let eves = upload(&app, "eve", "e.png", "image/png", PNG).await;
        let text = upload(&app, "ada", "a.txt", "text/plain", b"hello").await;
        for (file, code) in [(&eves, "og_file_id:not_found"), (&text, "og_file_id:not_image")] {
            let (status, problem, _) =
                put(&app, "ada", &id, "vi", "*", json!({"og_file_id": file})).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(field_codes(&problem), [code]);
        }
        // Hỏng sau khi gắn (ngôn ngữ không có): không để lại liên kết.
        let wrong = put(&app, "ada", &id, "fr", "*", json!({"og_file_id": first})).await;
        assert_eq!(wrong.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(attached(&app, &id).await, set(&[]));

        for locale in ["vi", "en"] {
            saved(&app, &id, locale, json!({"og_file_id": first})).await;
        }
        let page = "/terms/category/anh?locale=vi";
        let shown = public(&app, page).await["term"]["seo"].clone();
        assert_eq!((&shown["og_file_id"], &shown["og_image_url"]), (&json!(first), &Value::Null));
        set_public(&app, "ada", &first, true).await;
        let shown = public(&app, page).await["term"]["seo"]["og_image_url"].clone();
        assert!(shown.as_str().unwrap().contains(&first), "{shown}");

        saved(&app, &id, "vi", json!({"og_file_id": second})).await;
        assert_eq!(attached(&app, &id).await, set(&[&first, &second]), "`en` còn dùng ảnh đầu");
        // Người không xem được ảnh vẫn sửa được chữ khi giữ nguyên ảnh.
        let keep = json!({"og_file_id": second, "meta_title": "Của Eve"});
        assert_eq!(put(&app, "eve", &id, "vi", "*", keep).await.0, StatusCode::OK);
        let remove = Some(json!({"remove_locales": ["en"]}));
        let (status, answer) = call(&app, "PATCH", &format!("/terms/{id}"), "ada", remove).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        deliver(&app).await;
        assert_eq!(attached(&app, &id).await, set(&[&second]));
        // Thêm lại ngôn ngữ đã bỏ: SEO cũ không sống lại.
        let again = json!({"translations": [{"locale": "en", "name": "Again"}]});
        call(&app, "PATCH", &format!("/terms/{id}"), "ada", Some(again)).await;
        assert_eq!(get(&app, "ada", &id).await["translations"][0]["og_file_id"], Value::Null);

        let (status, _) = call(&app, "DELETE", &format!("/terms/{id}"), "ada", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        deliver(&app).await;
        assert_eq!(attached(&app, &id).await, set(&[]));
        let (status, _) = call(&app, "GET", &format!("/terms/{id}/seo"), "ada", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Hai người cùng đặt ảnh từ một phiên bản: đúng một người thắng, chỉ ảnh của người thắng còn gắn.
#[tokio::test]
async fn sua_dong_thoi_mot_nguoi_thang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = term(&app, "ada", "tag", "tranh-nhau").await;
        let etag = format!("\"{}\"", get(&app, "ada", &id).await["version"].as_str().unwrap());
        let mine = upload(&app, "ada", "a.png", "image/png", PNG).await;
        let eves = upload(&app, "eve", "e.png", "image/png", PNG).await;
        let (first, second) = tokio::join!(
            put(&app, "ada", &id, "vi", &etag, json!({"og_file_id": mine})),
            put(&app, "eve", &id, "vi", &etag, json!({"og_file_id": eves})),
        );
        let mut statuses = [first.0, second.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::PRECONDITION_FAILED]);
        let winner = if first.0 == StatusCode::OK { &mine } else { &eves };
        deliver(&app).await;
        assert_eq!(attached(&app, &id).await, set(&[winner]));
        let read = get(&app, "ada", &id).await;
        assert_eq!(read["translations"][1]["og_file_id"], json!(winner));
    })
    .await
    .unwrap();
}

/// Tool MCP: cùng service, permission, `version`; SEO do agent viết thì chữ của ngôn ngữ đó mang nhãn `ai_generated`.
#[tokio::test]
async fn tool_va_nhan_ai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = term(&app, "ada", "category", "agent").await;
        live_post(&app, "ada", "Bài agent", &id).await;
        let (ada, cam) = (app.mcp("ada").await.unwrap(), app.mcp("cam").await.unwrap());
        let read = cam.call_tool(tool("content.get_term_seo", json!({"id": id}))).await.unwrap();
        let read = read.structured_content.unwrap();
        let version = read["data"]["version"].as_str().unwrap().to_owned();
        let args = json!({"id": id, "version": version, "locale": "vi", "meta_title": "Từ agent"});
        let done = ada.call_tool(tool("content.set_term_seo", args.clone())).await.unwrap();
        assert_ne!(done.is_error, Some(true), "{done:?}");
        let done = done.structured_content.unwrap();
        assert_eq!(done["data"]["translations"][1]["meta_title"], "Từ agent");
        let stale = ada.call_tool(tool("content.set_term_seo", args)).await.unwrap();
        assert_eq!(stale.is_error, Some(true), "phiên bản cũ");
        let names: Vec<String> =
            cam.list_all_tools().await.unwrap().iter().map(|tool| tool.name.to_string()).collect();
        assert!(names.contains(&"content.get_term_seo".to_owned()));
        assert!(!names.contains(&"content.set_term_seo".to_owned()));

        let (_, term) = call(&app, "GET", &format!("/terms/{id}"), "ada", None).await;
        let labels: Vec<&Value> = term["data"]["translations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| &t["ai_label"])
            .collect();
        assert_eq!(labels, ["none", "ai_generated"]);
        let shown = public(&app, "/terms/category/agent?locale=vi").await;
        assert_eq!(shown["term"]["ai"]["label"], "ai_generated");
    })
    .await
    .unwrap();
}

/// Người của nhánh B không đọc, không sửa được SEO chuyên mục của nhánh A; người chỉ đọc nhánh A thì 403 khi sửa. Trang công
/// khai của website B không có SEO của A.
#[tokio::test]
async fn theo_pham_vi_website() {
    TestDatabase::run(async |test| {
        let (app, tree) = org_tests::app(test).await;
        crate::org_public_tests::sites(&app, &tree).await;
        let id = term(&app, "north", "category", "muc-a").await;
        let uri = format!("/terms/{id}/seo/vi");
        let body = json!({"meta_title": "SEO nhánh A"});
        for (who, expected) in [
            ("south", StatusCode::NOT_FOUND),
            ("unit", StatusCode::FORBIDDEN),
            ("north", StatusCode::OK),
        ] {
            let (status, answer) = call(&app, "PUT", &uri, who, Some(body.clone())).await;
            assert_eq!(status, expected, "{who}: {answer}");
        }
        let (status, _) = call(&app, "GET", &format!("/terms/{id}/seo"), "south", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        live_post(&app, "north", "Bài A", &id).await;
        let page = |site: &str| format!("/terms/category/muc-a?locale=vi&site={site}");
        let (status, shown) = crate::org_public_tests::fetch_json(&app, &page("a")).await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        assert_eq!(shown["data"]["term"]["seo"]["meta_title"], "SEO nhánh A");
        let (status, _) = crate::org_public_tests::fetch_json(&app, &page("b")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khong_thay_seo_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant("neighbour")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &MANAGER)
            .user_in("neighbour", "token-neighbour", ADA, &MANAGER)
            .user_in("own", "token-own", ADA, &MANAGER)
            .module(autoxide_files::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let mut made = Vec::new();
        for who in ["token-shared", "token-neighbour", "token-own"] {
            let id = term(&app, who, "category", "chung").await;
            let image = upload(&app, who, "a.png", "image/png", PNG).await;
            let body = json!({"meta_title": format!("LEAK-{who}"), "og_file_id": image});
            assert_eq!(put(&app, who, &id, "vi", "*", body).await.0, StatusCode::OK);
            made.push((who, id, image));
        }
        for (owner, id, image) in &made {
            for (other, theirs, _) in made.iter().filter(|(other, ..)| other != owner) {
                let marker = format!("LEAK-{owner}");
                let leaks = leak_check(&app, other, &marker, &[("id", id.clone())]).await.unwrap();
                assert_eq!(leaks, Vec::<String>::new());
                let status = put(&app, other, id, "vi", "*", json!({"meta_title": "x"})).await.0;
                assert_eq!(status, StatusCode::NOT_FOUND);
                let borrowed = json!({"og_file_id": image});
                let (_, problem, _) = put(&app, other, theirs, "en", "*", borrowed).await;
                assert_eq!(field_codes(&problem), ["og_file_id:not_found"]);
            }
        }
    })
    .await
    .unwrap();
}

/// Trang chuyên mục: số câu SQL như nhau với 1 hay 8 bài, có SEO hay chưa.
#[tokio::test]
async fn so_truy_van_khong_doi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = term(&app, "ada", "category", "dem").await;
        let measure = async || {
            let uri = "/api/v1/content/public/terms/category/dem?locale=vi";
            // Lần đầu nạp cache cài đặt theo khách của core; đo lần sau.
            app.get(uri).send().await.unwrap();
            let (answer, statements) = app.statements(app.get(uri).send()).await;
            assert_eq!(answer.unwrap().status_code(), StatusCode::OK);
            let seo = statements.iter().filter(|sql| sql.contains("content_term_seo")).count();
            assert_eq!(seo, 1, "{statements:#?}");
            // Địa chỉ ảnh là một câu của `files`, chỉ có khi trang có ảnh.
            statements.iter().filter(|sql| !sql.contains("files_file")).count()
        };
        live_post(&app, "ada", "Bài đầu", &id).await;
        let few = measure().await;
        let image = upload(&app, "ada", "a.png", "image/png", PNG).await;
        saved(&app, &id, "vi", json!({"meta_title": "SEO", "og_file_id": image})).await;
        for index in 0..7 {
            live_post(&app, "ada", &format!("Bài {index}"), &id).await;
        }
        assert_eq!(measure().await, few);
    })
    .await
    .unwrap();
}
