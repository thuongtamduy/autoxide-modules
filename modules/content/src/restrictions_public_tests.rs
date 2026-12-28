//! Bài bị ẩn vì lý do pháp lý (`restrictions.rs`), phía người đọc: 451 ở địa chỉ hiện tại, địa chỉ cũ và link xem trước,
//! không lộ gì; vắng mặt ở danh sách, tìm kiếm, trang chuyên mục / tác giả, sitemap, feed, hreflang và ở thứ module khác
//! (menu, bình luận) đọc; gỡ ẩn thì trở lại y như cũ. Chạy trên SQLite và PostgreSQL.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::Content;
use crate::org_tests::{ALL, app as org_app, call, entry as entry_at, id, made, publish};
use crate::support_tests::stored;

const SECRET: &str = "test-only-preview-secret-not-real-0123456789";
/// Chữ chỉ có trong bài bị ẩn: không được xuất hiện ở bất kỳ câu trả lời công khai nào.
const MARKER: &str = "chu-vi-pham";

pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    let mut all = ALL.to_vec();
    all.push("kernel.settings.manage");
    TestApp::builder(test)
        .user("ada", 0xada, &all)
        .setting("APP_CONTENT_PREVIEW_SECRET", SECRET)
        .setting("APP_CONTENT_SITE_URL", "https://example.com")
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Lệnh ẩn hợp lệ ít trường nhất.
pub(crate) fn complaint() -> Value {
    json!({"source": "complaint", "reason": "defamation", "basis": "Bộ luật Dân sự Điều 34"})
}

/// Ẩn mục, trả id lệnh ẩn.
pub(crate) async fn restrict(app: &TestApp, who: &str, entry: &str) -> String {
    let done = made(app, &format!("/entries/{entry}/restrictions"), who, complaint()).await;
    assert_eq!(done["entry_restricted"], true, "{done}");
    id(&done["restriction"])
}

pub(crate) async fn lift(app: &TestApp, who: &str, restriction: &str) -> Value {
    let why = json!({"lift_reason": "Khiếu nại không đúng"});
    made(app, &format!("/restrictions/{restriction}/lift"), who, why).await
}

async fn get(app: &TestApp, uri: &str) -> TestResponse {
    app.get(&format!("/api/v1/content/public{uri}")).send().await.unwrap()
}

pub(crate) async fn resolve(app: &TestApp, path: &str) -> (StatusCode, Value) {
    let answer = get(app, &format!("/resolve?locale=vi&path={path}")).await;
    (answer.status_code(), answer.json())
}

/// Mọi câu trả lời công khai có thể nhắc tới bài: (đường gọi, thân).
async fn everywhere(app: &TestApp, other: &str) -> Vec<(String, String)> {
    let mut all = Vec::new();
    for uri in [
        "/entries?locale=vi".to_owned(),
        "/entries?locale=vi&q=vi-pham".to_owned(),
        "/entries?locale=vi&count=true".to_owned(),
        "/terms/tag/the?locale=vi".to_owned(),
        "/authors/tac-gia?locale=vi".to_owned(),
        "/sitemap.xml".to_owned(),
        "/sitemap.xml?locale=vi&kind=post&after=00000000-0000-0000-0000-000000000000".to_owned(),
        "/feed.xml?locale=vi".to_owned(),
        // Bản dịch vẫn đăng: hreflang của nó không được nhắc tới bài bị ẩn.
        format!("/resolve?locale=en&path=/bai-viet/{other}"),
    ] {
        let answer = get(app, &uri).await;
        all.push((uri, answer.text()));
    }
    all
}

/// Bài `vi` mang [`MARKER`] cùng thẻ, tác giả, từng ở địa chỉ `/dia-chi-cu`; bản dịch `en` đang đăng ở `/other`.
async fn story(app: &TestApp) -> String {
    let title = format!("Bài {MARKER}");
    let post = id(&entry_at(app, "ada", None, "post", &title, "dia-chi-cu").await);
    let tag =
        json!({"kind": "tag", "translations": [{"locale": "vi", "name": "Thẻ", "slug": "the"}]});
    let tag = id(&made(app, "/terms", "ada", tag).await);
    let author = json!({"name": "Tác giả", "slug": "tac-gia"});
    let author = id(&made(app, "/authors", "ada", author).await);
    for (uri, body) in [
        (format!("/entries/{post}/terms"), json!({"term_ids": [tag]})),
        (format!("/entries/{post}/authors"), json!({"author_ids": [author]})),
    ] {
        assert_eq!(call(app, "PUT", &uri, "ada", Some(body)).await.0, StatusCode::OK);
    }
    publish(app, "ada", &post).await;
    let change = json!({"slug": MARKER});
    let (status, _) = call(app, "PATCH", &format!("/entries/{post}"), "ada", Some(change)).await;
    assert_eq!(status, StatusCode::OK);
    publish(app, "ada", &post).await;
    let english = json!({"locale": "en", "title": "Other", "slug": "other"});
    let english = id(&made(app, &format!("/entries/{post}/translations"), "ada", english).await);
    publish(app, "ada", &english).await;
    post
}

#[tokio::test]
async fn an_thi_451_va_vang_mat_moi_noi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = story(&app).await;
        let here = format!("/bai-viet/{MARKER}");
        let before = everywhere(&app, "other").await;
        for (uri, body) in &before {
            assert!(body.contains(MARKER), "chưa ẩn thì phải thấy ở {uri}: {body}");
        }
        let shown = resolve(&app, &here).await;
        assert_eq!(shown.0, StatusCode::OK);

        let restriction = restrict(&app, "ada", &post).await;
        // Địa chỉ hiện tại và địa chỉ cũ (từng 301 tới đây): 451, cùng một câu không nói gì về bài.
        for path in [here.as_str(), "/bai-viet/dia-chi-cu"] {
            let answer = get(&app, &format!("/resolve?locale=vi&path={path}")).await;
            assert_eq!(answer.status_code().as_u16(), 451, "{path}: {}", answer.text());
            assert_eq!(answer.json()["code"], "content.public_restricted");
            let text = answer.text();
            for secret in ["Bộ luật", "defamation", "complaint", "Bài "] {
                assert!(!text.contains(secret), "{path}: {text}");
            }
            assert!(answer.header("cache-control").contains("public"), "{path}");
            assert!(!answer.header("etag").is_empty(), "{path}");
        }
        for (uri, body) in everywhere(&app, "other").await {
            assert!(!body.contains(MARKER), "{uri}: {body}");
            if uri.contains("count=true") {
                let page: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(page["pagination"]["total"], 0, "{body}");
            }
        }
        // Thẻ, tác giả chỉ có bài này: trang của chúng 404 như chưa có bài nào.
        assert_eq!(
            get(&app, "/terms/tag/the?locale=vi").await.status_code(),
            StatusCode::NOT_FOUND
        );
        // Menu và bình luận đọc qua trait này.
        let content = app.api::<dyn Content>().unwrap();
        let ids = [Uuid::parse_str(&post).unwrap()];
        let tenant = app.default_tenant();
        assert_eq!(content.published_entries(&tenant, &ids).await.unwrap(), Vec::new());

        lift(&app, "ada", &restriction).await;
        assert_eq!(resolve(&app, &here).await, shown, "gỡ ẩn thì hiện lại đúng bản cũ");
        assert_eq!(everywhere(&app, "other").await, before);
        assert_eq!(resolve(&app, "/bai-viet/dia-chi-cu").await.1["data"]["result"], "redirect");
        assert_eq!(content.published_entries(&tenant, &ids).await.unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Mục được gỡ trong lúc bị ẩn: địa chỉ vẫn 451 (lý do pháp lý còn đó), gỡ ẩn xong mới là 410.
#[tokio::test]
async fn go_trong_luc_an_van_451() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = id(&entry_at(&app, "ada", None, "post", "Bài", "bai").await);
        publish(&app, "ada", &post).await;
        let restriction = restrict(&app, "ada", &post).await;
        made(&app, &format!("/entries/{post}/unpublish"), "ada", json!({})).await;
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0.as_u16(), 451);
        let lifted = lift(&app, "ada", &restriction).await;
        assert_eq!(lifted["entry_restricted"], false);
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0, StatusCode::GONE);
    })
    .await
    .unwrap();
}

/// Trang cha bị ẩn: trang con vẫn đọc, sửa, đăng lại được; địa chỉ của trang cha vẫn giữ chỗ.
#[tokio::test]
async fn trang_cha_bi_an_trang_con_van_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let parent = id(&entry_at(&app, "ada", None, "page", "Cha", "cha").await);
        publish(&app, "ada", &parent).await;
        let child = json!({"kind": "page", "locale": "vi", "title": "Con", "slug": "con", "parent_id": parent});
        let child = id(&made(&app, "/entries", "ada", child).await);
        publish(&app, "ada", &child).await;
        let restriction = restrict(&app, "ada", &parent).await;
        assert_eq!(resolve(&app, "/cha").await.0.as_u16(), 451);
        assert_eq!(resolve(&app, "/cha/con").await.0, StatusCode::OK);
        let change = json!({"title": "Con mới"});
        call(&app, "PATCH", &format!("/entries/{child}"), "ada", Some(change)).await;
        publish(&app, "ada", &child).await;
        assert_eq!(resolve(&app, "/cha/con").await.1["data"]["entry"]["title"], "Con mới");
        lift(&app, "ada", &restriction).await;
        assert_eq!(resolve(&app, "/cha").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_xem_truoc_phat_truoc_luc_an_khong_mo_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = id(&entry_at(&app, "ada", None, "post", "Bài", "bai").await);
        let token = made(&app, &format!("/entries/{post}/preview-token"), "ada", json!({})).await;
        let open = format!("/preview?token={}", token["token"].as_str().unwrap());
        assert_eq!(get(&app, &open).await.status_code(), StatusCode::OK);
        let restriction = restrict(&app, "ada", &post).await;
        let answer = get(&app, &open).await;
        assert_eq!(answer.status_code().as_u16(), 451, "{}", answer.text());
        assert_eq!(answer.header("cache-control"), "no-store");
        let ask = format!("/entries/{post}/preview-token");
        let (status, problem) = call(&app, "POST", &ask, "ada", None).await;
        assert_eq!(
            (status, &problem["code"]),
            (StatusCode::CONFLICT, &json!("content.entry_restricted"))
        );
        lift(&app, "ada", &restriction).await;
        assert_eq!(get(&app, &open).await.status_code(), StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Bài bị ẩn của nhánh khác: website không thấy nhánh đó nên vẫn là 404, không lộ rằng ở đó có một bài bị ẩn.
#[tokio::test]
async fn website_khac_thay_404_chu_khong_phai_451() {
    TestDatabase::run(async |test| {
        let (app, tree) = org_app(test).await;
        let post = id(&entry_at(&app, "south", Some(tree.b), "post", "Bài B", "bai-b").await);
        publish(&app, "south", &post).await;
        restrict(&app, "south", &post).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid()}});
        let set = app.put("/api/v1/kernel/settings/content.sites").token("boss");
        let set = set.json(json!({"value": sites.to_string()})).send().await.unwrap();
        assert_eq!(set.status_code(), StatusCode::OK, "{}", set.text());
        let at = |site: &str| format!("/resolve?locale=vi&path=/bai-viet/bai-b&site={site}");
        assert_eq!(get(&app, &at("b")).await.status_code().as_u16(), 451);
        assert_eq!(get(&app, &at("a")).await.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Chuyên mục con chỉ có một bài mà bài đó bị ẩn: menu tự liệt kê không hiện nó, như khi chưa có bài.
#[tokio::test]
async fn chuyen_muc_chi_co_bai_bi_an_khong_vao_menu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let term = |slug: &str, parent: Option<&str>| {
            json!({"kind": "category", "parent_id": parent,
                "translations": [{"locale": "vi", "name": slug, "slug": slug}]})
        };
        let root = id(&made(&app, "/terms", "ada", term("goc", None)).await);
        let child = id(&made(&app, "/terms", "ada", term("con", Some(&root))).await);
        let post = id(&entry_at(&app, "ada", None, "post", "Bài", "bai").await);
        let body = Some(json!({"term_ids": [child]}));
        call(&app, "PUT", &format!("/entries/{post}/terms"), "ada", body).await;
        publish(&app, "ada", &post).await;
        let content = app.api::<dyn Content>().unwrap();
        let tenant = app.default_tenant();
        let parents = [Uuid::parse_str(&root).unwrap()];
        let children = async || {
            content.children_of_categories(&tenant, &parents, "vi", 10).await.unwrap().len()
        };
        assert_eq!(children().await, 1);
        let restriction = restrict(&app, "ada", &post).await;
        assert_eq!(children().await, 0);
        lift(&app, "ada", &restriction).await;
        assert_eq!(children().await, 1);
    })
    .await
    .unwrap();
}

/// Địa chỉ cũ của mục đang ẩn không nhường chỗ: bài khác không đăng vào được, chuyển hướng ở đó không sửa, xoá, thay được — kể cả
/// khi mục đã bị gỡ khỏi website. Gỡ ẩn rồi thì dùng lại được.
#[tokio::test]
async fn dia_chi_cu_cua_bai_bi_an_khong_bi_chiem() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = story(&app).await;
        let restriction = restrict(&app, "ada", &post).await;
        made(&app, &format!("/entries/{post}/unpublish"), "ada", json!({})).await;
        let other = id(&entry_at(&app, "ada", None, "post", "Khác", "dia-chi-cu").await);
        let listed = call(&app, "GET", "/redirects", "ada", None).await.1;
        let former = id(listed["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["from_path"] == "/dia-chi-cu")
            .unwrap());
        let redirect = format!("/redirects/{former}");
        for (method, uri, body) in [
            ("POST", format!("/entries/{other}/publish"), None),
            ("DELETE", redirect.clone(), None),
            ("PATCH", redirect, Some(json!({"status_code": 301, "to_url": "/khac"}))),
        ] {
            let (status, problem) = call(&app, method, &uri, "ada", body).await;
            assert_eq!(status, StatusCode::CONFLICT, "{method} {uri}: {problem}");
            assert_eq!(problem["code"], "content.entry_restricted", "{method} {uri}");
        }
        for path in ["/bai-viet/dia-chi-cu", &format!("/bai-viet/{MARKER}")] {
            assert_eq!(resolve(&app, path).await.0.as_u16(), 451, "{path}");
        }
        lift(&app, "ada", &restriction).await;
        publish(&app, "ada", &other).await;
        assert_eq!(resolve(&app, "/bai-viet/dia-chi-cu").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Mọi cách khác để thứ khác hiện ra thay 451 ở địa chỉ của bài đang ẩn: chuyển hướng tay ở địa chỉ cũ hay hiện tại, trang ở đúng
/// địa chỉ đầy đủ của bài viết, và rời địa chỉ để lộ chuyển hướng tay đang bị che.
#[tokio::test]
async fn khong_gi_thay_duoc_451() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let refused = async |method: &str, uri: &str, body: Option<Value>| {
            let (status, problem) = call(&app, method, uri, "ada", body).await;
            assert_eq!(status, StatusCode::CONFLICT, "{method} {uri}: {problem}");
            assert_eq!(problem["code"], "content.entry_restricted", "{method} {uri}");
        };
        // Trang `/blog` và tiền tố `/blog` cùng có từ trước khi module kiểm lúc lưu: từ đó về sau không tạo được trang ở đó nữa.
        let blog = id(&entry_at(&app, "ada", None, "page", "Blog", "blog").await);
        publish(&app, "ada", &blog).await;
        let mut pages = Vec::new();
        for slug in ["dia-chi-cu", MARKER] {
            let page = json!({"kind": "page", "locale": "vi", "title": "Trang", "slug": slug, "parent_id": blog});
            pages.push(id(&made(&app, "/entries", "ada", page).await));
        }
        stored(&app, "ada", "content.post_prefix", "/blog").await;
        let post = story(&app).await;
        let here = format!("/blog/{MARKER}");
        // Chuyển hướng tay đặt sẵn, đang bị bài che.
        made(&app, "/redirects", "ada", json!({"from_path": here, "to_url": "/khac"})).await;
        let other = made(&app, "/redirects", "ada", json!({"from_path": "/tu-do", "to_url": "/khac"}));
        let other = id(&other.await);
        let restriction = restrict(&app, "ada", &post).await;

        // Địa chỉ cũ của bài viết nằm ở phạm vi khác với chuyển hướng tay.
        let taking = json!({"from_path": "/blog/dia-chi-cu", "to_url": "/khac"});
        refused("POST", "/redirects", Some(taking.clone())).await;
        refused("PATCH", &format!("/redirects/{other}"), Some(taking)).await;
        // Trang `/blog/…` đứng trước bài viết khi tra địa chỉ: bản nháp có từ trước không đăng được vào tiền tố của bài viết.
        for page in &pages {
            let (status, problem) =
                call(&app, "POST", &format!("/entries/{page}/publish"), "ada", None).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(problem["code"], "content.path_is_prefix");
        }
        for action in ["unpublish", "archive"] {
            let uri = format!("/entries/{post}/{action}");
            let (status, problem) = call(&app, "POST", &uri, "ada", None).await;
            assert_eq!(status, StatusCode::CONFLICT, "{problem}");
            assert_eq!(problem["code"], "content.restricted_address_used");
            assert!(problem["detail"].as_str().unwrap().contains(&here), "{problem}");
        }
        for path in ["/blog/dia-chi-cu", &here] {
            assert_eq!(resolve(&app, path).await.0.as_u16(), 451, "{path}");
        }
        // Bản tiếng Anh là mục khác, ngôn ngữ khác: không bị giữ.
        let free = json!({"from_path": "/blog/dia-chi-cu", "to_url": "/x", "locale": "en"});
        made(&app, "/redirects", "ada", free).await;

        lift(&app, "ada", &restriction).await;
        made(&app, &format!("/entries/{post}/unpublish"), "ada", json!({})).await;
        assert_eq!(resolve(&app, &here).await.1["data"]["result"], "redirect");
    })
    .await
    .unwrap();
}

/// Bài viết không có tiền tố thì địa chỉ của nó lẫn với địa chỉ của trang: trang không chiếm được địa chỉ cũ của bài đang bị ẩn.
#[tokio::test]
async fn trang_khong_chiem_dia_chi_bai_bi_an_o_goc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        stored(&app, "ada", "content.post_prefix", "/").await;
        let post = story(&app).await;
        let page = id(&entry_at(&app, "ada", None, "page", "Trang", "dia-chi-cu").await);
        let restriction = restrict(&app, "ada", &post).await;
        let uri = format!("/entries/{page}/publish");
        let (status, problem) = call(&app, "POST", &uri, "ada", None).await;
        assert_eq!(
            (status, &problem["code"]),
            (StatusCode::CONFLICT, &json!("content.entry_restricted")),
            "{problem}"
        );
        assert_eq!(resolve(&app, "/dia-chi-cu").await.0.as_u16(), 451);
        lift(&app, "ada", &restriction).await;
        publish(&app, "ada", &page).await;
        assert_eq!(resolve(&app, "/dia-chi-cu").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Website khác của cùng khách (không đọc được bài) cũng không chiếm được địa chỉ, và chỉ biết địa chỉ đã có người dùng.
#[tokio::test]
async fn website_khac_khong_chiem_duoc_dia_chi() {
    TestDatabase::run(async |test| {
        let (app, tree) = org_app(test).await;
        let post = id(&entry_at(&app, "south", Some(tree.b), "post", "Bài B", "bai-b").await);
        publish(&app, "south", &post).await;
        restrict(&app, "south", &post).await;
        let taking = json!({"from_path": "/bai-viet/bai-b", "to_url": "/x"});
        let (status, problem) = call(&app, "POST", "/redirects", "north", Some(taking)).await;
        assert_eq!(
            (status, &problem["code"]),
            (StatusCode::CONFLICT, &json!("content.path_reserved"))
        );
        assert!(!problem.to_string().contains(&post), "{problem}");
    })
    .await
    .unwrap();
}
