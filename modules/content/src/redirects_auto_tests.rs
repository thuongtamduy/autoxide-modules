//! Test chuyển hướng tự động: đổi slug rồi đăng lại (bài viết), chuyển trang / đổi slug trang cha (cả cây con), gộp
//! chuỗi, không vòng, gỡ / lưu trữ / xoá → 410, đăng lại bỏ 410, chuyển hướng tay không bị đè và chặn đăng vào địa chỉ
//! của nó, sửa / xoá chuyển hướng tự động, phạm vi bài viết tách trang, cách ly khách, đổi địa chỉ đồng thời trên cùng
//! cây. Chạy trên SQLite và PostgreSQL như mọi test của module.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::addresses::scope_of;
use crate::publish::Published;
use crate::redirects::{AUTO, MANUAL, POSTS, Redirect, SITE};
use crate::tests::{create, events};

const ALL: [&str; 5] =
    ["content.read", "content.write", "content.delete", "content.publish", "content.manage"];
const ADA: u128 = 0xada;

/// Một chuyển hướng như test so: (mã, đích, nguồn gốc).
type Row = (i32, Option<String>, String);

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test).user("ada", ADA, &ALL).module(crate::module()).build().await.unwrap()
}

/// Một mục tiếng Việt của `token` (trang dưới `parent` nếu có). Trả id.
async fn entry(app: &TestApp, token: &str, kind: &str, slug: &str, parent: Option<&str>) -> String {
    let mut body = json!({"kind": kind, "locale": "vi", "title": slug, "slug": slug});
    if let Some(parent) = parent {
        body["parent_id"] = json!(parent);
    }
    let (status, created) = create(app, token, body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// `POST /entries/{id}/<action>` với `If-Match: *`.
async fn act(app: &TestApp, token: &str, id: &str, action: &str) -> (StatusCode, Value) {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/{action}"))
        .token(token)
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

/// `act` phải qua.
async fn ok(app: &TestApp, id: &str, action: &str) {
    let (status, answer) = act(app, "ada", id, action).await;
    assert_eq!(status, StatusCode::OK, "{action}: {answer}");
}

/// Đổi slug nháp (`If-Match: *`).
async fn set_slug(app: &TestApp, token: &str, id: &str, slug: &str) {
    let answer = app
        .patch(&format!("/api/v1/content/entries/{id}"))
        .token(token)
        .header("if-match", "*")
        .json(json!({"slug": slug}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
}

async fn move_to(app: &TestApp, id: &str, parent: Option<&str>) -> (StatusCode, Value) {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/move"))
        .token("ada")
        .header("if-match", "*")
        .json(json!({"parent_id": parent}))
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

/// Tạo chuyển hướng tay (phạm vi website). Trả id.
async fn manual(app: &TestApp, from: &str, to: &str) -> String {
    let answer = app
        .post("/api/v1/content/redirects")
        .token("ada")
        .json(json!({"from_path": from, "to_url": to}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    answer.json()["data"]["id"].as_str().unwrap().to_owned()
}

/// Mọi chuyển hướng của khách.
async fn rows(tenant: &TenantContext) -> Vec<Redirect> {
    tenant.db().read().find::<Redirect>().all().await.unwrap()
}

/// Chuyển hướng của phạm vi `scope`: nguồn → (mã, đích, nguồn gốc).
async fn map(tenant: &TenantContext, scope: &str) -> BTreeMap<String, Row> {
    rows(tenant)
        .await
        .into_iter()
        .filter(|row| row.scope == scope)
        .map(|row| (row.from_path, (row.status_code, row.to_url, row.source)))
        .collect()
}

fn moved(to: &str) -> Row {
    (301, Some(to.to_owned()), AUTO.to_owned())
}

fn gone() -> Row {
    (410, None, AUTO.to_owned())
}

fn expect(pairs: &[(&str, Row)]) -> BTreeMap<String, Row> {
    pairs.iter().map(|(from, value)| ((*from).to_owned(), value.clone())).collect()
}

/// Luật của chuyển hướng tự động trên toàn khách: mỗi dòng tự động thuộc một mục; mục đang đăng thì 301 thẳng tới địa
/// chỉ đã đăng hiện tại của nó, không thì 410; không chuyển hướng nào ở một địa chỉ đang đăng; không dòng nào trỏ
/// về chính nó.
async fn assert_consistent(tenant: &TenantContext) {
    let published = tenant.db().read().find::<Published>().all().await.unwrap();
    let live: HashMap<Uuid, String> =
        published.iter().map(|row| (row.entry_id, row.path.clone())).collect();
    let addresses: Vec<(String, String)> =
        published.iter().map(|row| (scope_of(&row.kind).to_owned(), row.path.clone())).collect();
    for row in rows(tenant).await {
        assert_ne!(row.to_path.as_deref(), Some(row.from_path.as_str()), "vòng: {row:?}");
        assert!(
            !addresses.contains(&(row.scope.clone(), row.from_path.clone())),
            "chuyển hướng ở địa chỉ đang đăng: {row:?}"
        );
        if row.source != AUTO {
            continue;
        }
        let entry = row.entry_id.expect("chuyển hướng tự động phải có entry_id");
        match live.get(&entry) {
            Some(path) => {
                assert_eq!(row.status_code, 301, "{row:?}");
                assert_eq!(row.to_path.as_deref(), Some(path.as_str()), "{row:?}");
            }
            None => {
                assert_eq!(row.status_code, 410, "{row:?}");
                assert_eq!(row.to_url, None, "{row:?}");
            }
        }
    }
}

#[tokio::test]
async fn bai_viet_doi_slug_dang_lai_ghi_301_gop_chuoi_khong_vong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let post = entry(&app, "ada", "post", "a", None).await;
        ok(&app, &post, "publish").await;
        assert!(rows(&tenant).await.is_empty());

        // Đổi slug nháp: địa chỉ đã đăng chưa đổi, chưa có chuyển hướng.
        set_slug(&app, "ada", &post, "b").await;
        assert!(rows(&tenant).await.is_empty());
        ok(&app, &post, "publish").await;
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/a", moved("/b"))]));
        // Bài viết ở phạm vi `post`: địa chỉ website (trang, chuyển hướng tay) không bị đụng.
        assert!(map(&tenant, SITE).await.is_empty());
        let row = rows(&tenant).await.remove(0);
        assert_eq!(row.entry_id, Some(Uuid::parse_str(&post).unwrap()));

        // Đổi lần nữa: chuỗi gộp — mọi địa chỉ cũ trỏ thẳng địa chỉ mới.
        set_slug(&app, "ada", &post, "c").await;
        ok(&app, &post, "publish").await;
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/a", moved("/c")), ("/b", moved("/c"))]));

        // Quay về địa chỉ đầu: chuyển hướng ở đó bị bỏ (không vòng /a → /a).
        set_slug(&app, "ada", &post, "a").await;
        ok(&app, &post, "publish").await;
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/b", moved("/a")), ("/c", moved("/a"))]));
        assert_consistent(&tenant).await;

        // REST và tool MCP thấy nguồn gốc, phạm vi, mục.
        let listed = app.get("/api/v1/content/redirects").token("ada").send().await.unwrap();
        let first = &listed.json()["data"][0];
        assert_eq!(first["source"], "auto", "{first}");
        assert_eq!(first["scope"], "post");
        assert_eq!(first["entry_id"], post.as_str());
        let ada = app.mcp("ada").await.unwrap();
        let found = ada
            .call_tool(tool("content.find_redirect", json!({"path": "/b/", "scope": "post"})))
            .await
            .unwrap();
        assert_eq!(found.structured_content.unwrap()["data"]["redirect"]["to_url"], "/a");
        let site =
            ada.call_tool(tool("content.find_redirect", json!({"path": "/b"}))).await.unwrap();
        assert_eq!(site.structured_content.unwrap()["data"]["redirect"], Value::Null);
        ada.cancel().await.unwrap();
        // Mỗi chuyển hướng tự động có event như chuyển hướng tay.
        let names = events(&app).await;
        assert!(names.iter().any(|name| name == "content.redirect_created"), "{names:?}");
        assert!(names.iter().any(|name| name == "content.redirect_updated"), "{names:?}");
        assert!(names.iter().any(|name| name == "content.redirect_deleted"), "{names:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chuyen_trang_va_doi_slug_trang_cha_ghi_301_ca_cay_con() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let q = entry(&app, "ada", "page", "q", None).await;
        let p = entry(&app, "ada", "page", "p", None).await;
        let c = entry(&app, "ada", "page", "c", Some(&p)).await;
        for id in [&q, &p, &c] {
            ok(&app, id, "publish").await;
        }

        let (status, answer) = move_to(&app, &p, Some(&q)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            map(&tenant, SITE).await,
            expect(&[("/p", moved("/q/p")), ("/p/c", moved("/q/p/c"))])
        );

        // Đổi slug trang cha rồi đăng lại: cả cây con đổi địa chỉ, chuyển hướng cũ gộp vào địa chỉ mới.
        set_slug(&app, "ada", &q, "q2").await;
        ok(&app, &q, "publish").await;
        assert_eq!(
            map(&tenant, SITE).await,
            expect(&[
                ("/p", moved("/q2/p")),
                ("/p/c", moved("/q2/p/c")),
                ("/q", moved("/q2")),
                ("/q/p", moved("/q2/p")),
                ("/q/p/c", moved("/q2/p/c")),
            ])
        );
        assert!(map(&tenant, POSTS).await.is_empty());

        // Chuyển trang về gốc: về lại địa chỉ cũ `/p`, chuyển hướng ở đó bị bỏ.
        let (status, answer) = move_to(&app, &p, None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            map(&tenant, SITE).await,
            expect(&[
                ("/q", moved("/q2")),
                ("/q/p", moved("/p")),
                ("/q/p/c", moved("/p/c")),
                ("/q2/p", moved("/p")),
                ("/q2/p/c", moved("/p/c")),
            ])
        );
        assert_consistent(&tenant).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn go_luu_tru_xoa_ghi_410_dang_lai_bo_410() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let post = entry(&app, "ada", "post", "a", None).await;
        ok(&app, &post, "publish").await;
        set_slug(&app, "ada", &post, "b").await;
        ok(&app, &post, "publish").await;

        // Gỡ: địa chỉ đang đăng và địa chỉ cũ thành 410.
        ok(&app, &post, "unpublish").await;
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/a", gone()), ("/b", gone())]));
        // Đăng lại ở cùng địa chỉ: bỏ 410 ở đó, địa chỉ cũ lại 301.
        ok(&app, &post, "publish").await;
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/a", moved("/b"))]));

        // Lưu trữ: 410; khôi phục về nháp: vẫn 410 (chưa có gì đăng ở đó).
        ok(&app, &post, "archive").await;
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/a", gone()), ("/b", gone())]));
        ok(&app, &post, "unarchive").await;
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/a", gone()), ("/b", gone())]));
        // Đăng lại với slug mới: mọi 410 của mục thành 301 tới địa chỉ mới.
        set_slug(&app, "ada", &post, "c").await;
        ok(&app, &post, "publish").await;
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/a", moved("/c")), ("/b", moved("/c"))]));
        // Đăng thẳng từ lưu trữ cũng vậy.
        ok(&app, &post, "archive").await;
        ok(&app, &post, "publish").await;
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/a", moved("/c")), ("/b", moved("/c"))]));
        assert_consistent(&tenant).await;

        // Xoá mục đang đăng: mọi địa chỉ của nó 410.
        let answer = app
            .delete(&format!("/api/v1/content/entries/{post}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(
            map(&tenant, POSTS).await,
            expect(&[("/a", gone()), ("/b", gone()), ("/c", gone())])
        );

        // Trang chưa từng đăng: lưu trữ / xoá không ghi gì.
        let draft = entry(&app, "ada", "page", "nhap", None).await;
        ok(&app, &draft, "archive").await;
        assert!(map(&tenant, SITE).await.is_empty());
        // Trang đang đăng bị xoá: 410 ở phạm vi website.
        let page = entry(&app, "ada", "page", "trang", None).await;
        ok(&app, &page, "publish").await;
        let answer = app
            .delete(&format!("/api/v1/content/entries/{page}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(map(&tenant, SITE).await, expect(&[("/trang", gone())]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chuyen_huong_tay_thang_tu_dong_va_chan_dang_vao_dia_chi_cua_no() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        // Đăng vào địa chỉ có chuyển hướng tay: 409, mục vẫn là nháp.
        manual(&app, "/gioi-thieu", "/lien-he").await;
        let about = entry(&app, "ada", "page", "gioi-thieu", None).await;
        let (status, problem) = act(&app, "ada", &about, "publish").await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.path_has_redirect");
        assert!(problem.to_string().contains("/gioi-thieu"), "{problem}");
        let draft =
            app.get(&format!("/api/v1/content/entries/{about}")).token("ada").send().await.unwrap();
        assert_eq!(draft.json()["data"]["status"], "draft");

        // Chuyển trang làm trang con rơi vào địa chỉ có chuyển hướng tay: 409, không đổi gì.
        let x = entry(&app, "ada", "page", "x", None).await;
        let y = entry(&app, "ada", "page", "y", Some(&x)).await;
        let z = entry(&app, "ada", "page", "z", None).await;
        for id in [&x, &y, &z] {
            ok(&app, id, "publish").await;
        }
        let blocker = manual(&app, "/z/x/y", "/khac").await;
        let (status, problem) = move_to(&app, &x, Some(&z)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.path_has_redirect");
        let site = map(&tenant, SITE).await;
        assert!(site.values().all(|(_, _, source)| source == MANUAL), "{site:?}");
        let answer = app
            .delete(&format!("/api/v1/content/redirects/{blocker}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT);

        // Chuyển hướng tay ở địa chỉ cũ: giữ nguyên, không bị đè.
        manual(&app, "/x", "/ngoai").await;
        let (status, answer) = move_to(&app, &x, Some(&z)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let site = map(&tenant, SITE).await;
        assert_eq!(site["/x"], (301, Some("/ngoai".to_owned()), MANUAL.to_owned()));
        assert_eq!(site["/x/y"], moved("/z/x/y"));

        // Người quản trị sửa chuyển hướng tự động: nó thành chuyển hướng tay, máy chủ không viết lại nữa.
        let auto = rows(&tenant).await.into_iter().find(|row| row.from_path == "/x/y").unwrap();
        let answer = app
            .patch(&format!("/api/v1/content/redirects/{}", auto.id))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"status_code": 302}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        assert_eq!(answer.json()["data"]["source"], "manual");
        assert_eq!(answer.json()["data"]["entry_id"], Value::Null);
        set_slug(&app, "ada", &z, "z2").await;
        ok(&app, &z, "publish").await;
        let site = map(&tenant, SITE).await;
        assert_eq!(site["/x/y"], (302, Some("/z/x/y".to_owned()), MANUAL.to_owned()));
        assert_eq!(site["/z/x/y"], moved("/z2/x/y"));
        assert_eq!(site["/z"], moved("/z2"));

        // Tạo chuyển hướng tay ở nguồn đang có chuyển hướng tự động: thay nó.
        let id = manual(&app, "/z/x", "/moi").await;
        let site = map(&tenant, SITE).await;
        assert_eq!(site["/z/x"], (301, Some("/moi".to_owned()), MANUAL.to_owned()));
        assert_eq!(rows(&tenant).await.iter().filter(|row| row.from_path == "/z/x").count(), 1);
        assert!(rows(&tenant).await.iter().any(|row| row.id.to_string() == id));
        // Xoá chuyển hướng tự động như chuyển hướng tay.
        let auto = rows(&tenant).await.into_iter().find(|row| row.from_path == "/z").unwrap();
        let answer = app
            .delete(&format!("/api/v1/content/redirects/{}", auto.id))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT);
        assert!(!map(&tenant, SITE).await.contains_key("/z"));
        assert_consistent(&tenant).await;
    })
    .await
    .unwrap();
}

/// Địa chỉ cũ được dùng lại cho mục khác: chuyển hướng tự động ở đó bị bỏ. Bài viết và trang cùng slug không đụng nhau.
#[tokio::test]
async fn dia_chi_dung_lai_cho_muc_khac_bo_chuyen_huong_tu_dong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let old = entry(&app, "ada", "page", "cu", None).await;
        ok(&app, &old, "publish").await;
        set_slug(&app, "ada", &old, "moi").await;
        ok(&app, &old, "publish").await;
        assert_eq!(map(&tenant, SITE).await, expect(&[("/cu", moved("/moi"))]));
        let new = entry(&app, "ada", "page", "cu", None).await;
        ok(&app, &new, "publish").await;
        assert!(map(&tenant, SITE).await.is_empty());

        // Bài viết slug `cu`: phạm vi riêng; trang `/cu` đang đăng không cản, không bị đụng.
        let post = entry(&app, "ada", "post", "cu", None).await;
        ok(&app, &post, "publish").await;
        set_slug(&app, "ada", &post, "cu-2").await;
        ok(&app, &post, "publish").await;
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/cu", moved("/cu-2"))]));
        assert!(map(&tenant, SITE).await.is_empty());
        // Trang cũ bị gỡ: 410 của nó ở phạm vi website, bài viết không đổi.
        ok(&app, &new, "unpublish").await;
        assert_eq!(map(&tenant, SITE).await, expect(&[("/cu", gone())]));
        assert_eq!(map(&tenant, POSTS).await, expect(&[("/cu", moved("/cu-2"))]));
        assert_consistent(&tenant).await;
    })
    .await
    .unwrap();
}

/// Hai khách cùng địa chỉ: chuyển hướng tự động của khách này không lộ, không chặn, không bị khách kia đụng.
#[tokio::test]
async fn khach_khong_thay_chuyen_huong_tu_dong_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &ALL)
            .user_in("own", "token-own", ADA, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other, slug) in
            [("token-shared", "token-own", "shared"), ("token-own", "token-shared", "own")]
        {
            let tenant = app.tenant(slug).await.unwrap();
            let post = entry(&app, owner, "post", "a", None).await;
            ok_as(&app, owner, &post, "publish").await;
            set_slug(&app, owner, &post, "b").await;
            ok_as(&app, owner, &post, "publish").await;
            assert_eq!(map(&tenant, POSTS).await, expect(&[("/a", moved("/b"))]));
            let redirect = rows(&tenant).await.remove(0).id.to_string();
            let leaks = leak_check(
                &app,
                other,
                "LEAK-NONE",
                &[("id", redirect.clone()), ("id", post.clone())],
            )
            .await
            .unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let answer = app
                .delete(&format!("/api/v1/content/redirects/{redirect}"))
                .token(other)
                .header("if-match", "*")
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
            assert_consistent(&tenant).await;
        }
        // Khách thứ hai đi cùng đường (`/a` → `/b`) mà không đụng khách đầu.
        let shared = app.tenant("shared").await.unwrap();
        assert_eq!(map(&shared, POSTS).await, expect(&[("/a", moved("/b"))]));
    })
    .await
    .unwrap();
}

async fn ok_as(app: &TestApp, token: &str, id: &str, action: &str) {
    let (status, answer) = act(app, token, id, action).await;
    assert_eq!(status, StatusCode::OK, "{action}: {answer}");
}

/// Hai việc đổi địa chỉ cùng lúc trên cùng cây (chuyển trang con lên gốc, đổi slug trang gốc rồi đăng lại): chạy lần
/// lượt, chuyển hướng tự động cuối cùng luôn trỏ thẳng địa chỉ hiện tại, không vòng, không ở địa chỉ đang đăng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doi_dia_chi_dong_thoi_tren_cung_cay_van_nhat_quan() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let tenant = app.default_tenant();
        for round in 0..3 {
            let root = entry(&app, "ada", "page", &format!("r{round}"), None).await;
            let a = entry(&app, "ada", "page", &format!("a{round}"), Some(&root)).await;
            let b = entry(&app, "ada", "page", &format!("b{round}"), Some(&a)).await;
            for id in [&root, &a, &b] {
                ok(&app, id, "publish").await;
            }
            set_slug(&app, "ada", &root, &format!("r{round}x")).await;
            let republish = {
                let app = app.clone();
                let root = root.clone();
                tokio::spawn(async move { act(&app, "ada", &root, "publish").await })
            };
            let lift = {
                let app = app.clone();
                let b = b.clone();
                tokio::spawn(async move { move_to(&app, &b, None).await })
            };
            let (republish, lift) = (republish.await.unwrap(), lift.await.unwrap());
            assert_eq!(republish.0, StatusCode::OK, "{}", republish.1);
            assert_eq!(lift.0, StatusCode::OK, "{}", lift.1);
            let site = map(&tenant, SITE).await;
            assert_eq!(site[&format!("/r{round}")], moved(&format!("/r{round}x")));
            assert_eq!(
                site[&format!("/r{round}/a{round}")],
                moved(&format!("/r{round}x/a{round}"))
            );
            // `b` lên gốc: mọi địa chỉ cũ của nó (có thể gồm `/r…x/a…/b…` nếu đăng lại chạy trước) trỏ `/b…`.
            assert_eq!(site[&format!("/r{round}/a{round}/b{round}")], moved(&format!("/b{round}")));
            assert_consistent(&tenant).await;
        }
    })
    .await
    .unwrap();
}

/// Bài A đổi slug rồi đăng lại (`/a` → `/b`) cùng lúc bài B đăng vào `/a`: B qua thì chuyển hướng tự động ở `/a` bị
/// bỏ (địa chỉ dùng lại), B thua thì 409 `content.slug_taken`; không bao giờ có chuyển hướng ở địa chỉ đang đăng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_bai_viet_tranh_dia_chi_cu_van_nhat_quan() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let tenant = app.default_tenant();
        for round in 0..3 {
            let a = entry(&app, "ada", "post", &format!("a{round}"), None).await;
            ok(&app, &a, "publish").await;
            set_slug(&app, "ada", &a, &format!("b{round}")).await;
            let b = entry(&app, "ada", "post", &format!("a{round}"), None).await;
            let tasks: Vec<_> = [a.clone(), b.clone()]
                .into_iter()
                .map(|id| {
                    let app = app.clone();
                    tokio::spawn(async move { act(&app, "ada", &id, "publish").await })
                })
                .collect();
            let mut answers = Vec::new();
            for task in tasks {
                answers.push(task.await.unwrap());
            }
            assert_eq!(answers[0].0, StatusCode::OK, "{}", answers[0].1);
            let posts = map(&tenant, POSTS).await;
            if answers[1].0 == StatusCode::OK {
                assert!(!posts.contains_key(&format!("/a{round}")), "{posts:?}");
            } else {
                assert_eq!(answers[1].0, StatusCode::CONFLICT, "{}", answers[1].1);
                assert_eq!(answers[1].1["code"], "content.slug_taken");
                assert_eq!(posts[&format!("/a{round}")], moved(&format!("/b{round}")));
            }
            assert_consistent(&tenant).await;
        }
    })
    .await
    .unwrap();
}

/// Tạo chuyển hướng tay cùng lúc đăng trang vào đúng địa chỉ đó: chạy lần lượt — trang qua (chuyển hướng tay đặt sau,
/// bị bản đã đăng che) hoặc trang nhận 409 `content.path_has_redirect`; chuyển hướng tay luôn còn nguyên.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tao_chuyen_huong_tay_cung_luc_dang_vao_dia_chi() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let tenant = app.default_tenant();
        for round in 0..3 {
            let page = entry(&app, "ada", "page", &format!("m{round}"), None).await;
            let publish = {
                let app = app.clone();
                tokio::spawn(async move { act(&app, "ada", &page, "publish").await })
            };
            let redirect = {
                let app = app.clone();
                tokio::spawn(async move { manual(&app, &format!("/m{round}"), "/khac").await })
            };
            let (publish, _) = (publish.await.unwrap(), redirect.await.unwrap());
            if publish.0 != StatusCode::OK {
                assert_eq!(publish.0, StatusCode::CONFLICT, "{}", publish.1);
                assert_eq!(publish.1["code"], "content.path_has_redirect");
            }
            let site = map(&tenant, SITE).await;
            assert_eq!(
                site[&format!("/m{round}")],
                (301, Some("/khac".to_owned()), MANUAL.to_owned())
            );
        }
    })
    .await
    .unwrap();
}
