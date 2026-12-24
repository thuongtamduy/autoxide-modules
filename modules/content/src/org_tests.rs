//! Nhiều website theo nút tổ chức (C16), phía quản trị: người có quyền ở nhánh A không đọc / sửa / đếm / tìm thấy dữ
//! liệu của nhánh B (mục, bản dịch, phiên bản, lịch, chờ duyệt, chuyên mục / thẻ, tác giả, chuyển hướng, vị trí /
//! banner), qua REST và tool MCP; nút của dòng mới; luật gắn (chuyên mục / tác giả / trang cha phải thấy được từ nút
//! của mục). Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantId, root_of};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase, branch_leak_check};
use serde_json::{Value, json};
use uuid::Uuid;

const MARKER: &str = "dau-nhanh-a";

/// Mọi permission của module.
pub(crate) const ALL: [&str; 10] = [
    "content.read",
    "content.write",
    "content.write_own",
    "content.delete",
    "content.delete_own",
    "content.publish",
    "content.manage",
    "content.placements.manage",
    "content.restrictions.manage",
    "content.restrictions.lift",
];

/// Cây gốc → A, B; A → A1.
pub(crate) struct Tree {
    pub root: OrgId,
    pub a: OrgId,
    pub b: OrgId,
    pub a1: OrgId,
}

fn grants(scope: Scope) -> Vec<(&'static str, Scope)> {
    ALL.iter().map(|name| (*name, scope)).collect()
}

/// `north`: mọi quyền ở nhánh A; `south`: ở nhánh B; `unit`: chỉ đọc đúng nút A; `boss`: toàn khách, kèm sửa cài đặt
/// theo khách.
pub(crate) async fn app(test: &TestDatabase) -> (TestApp, Tree) {
    app_with(test, |builder, _| builder).await
}

/// Như [`app`], `more` thêm phần của riêng test vào app trước khi dựng (`&Tree`: các nút sẽ có).
pub(crate) async fn app_with(
    test: &TestDatabase,
    more: impl for<'a> FnOnce(TestAppBuilder<'a>, &Tree) -> TestAppBuilder<'a>,
) -> (TestApp, Tree) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let (a, b, a1) = (org(), org(), org());
    let mut boss = ALL.to_vec();
    boss.push("kernel.settings.manage");
    let app = TestApp::builder(test)
        .member("north", 1, a, &grants(Scope::Subtree))
        .member("south", 2, b, &grants(Scope::Subtree))
        .member("unit", 3, a, &[("content.read", Scope::Unit)])
        // Người dùng thường của `TestApp` giữ permission cho cả khách.
        .user("boss", 4, &boss)
        .publish_users()
        .module(crate::module());
    // Khách mặc định của core có ID cố định; [`plant`] kiểm lại nút gốc.
    let default = TenantId::from_uuid(uuid::uuid!("00000000-0000-7000-8000-000000000001"));
    let tree = Tree { root: root_of(default), a, b, a1 };
    let app = more(app, &tree).build().await.unwrap();
    let planted = plant(&app, a, b, a1).await;
    assert_eq!(planted.root, tree.root);
    (app, planted)
}

/// Dựng cây gốc → `a`, `b`; `a` → `a1` trong khách mặc định của `app`.
pub(crate) async fn plant(app: &TestApp, a: OrgId, b: OrgId, a1: OrgId) -> Tree {
    let tenant = app.default_tenant().id();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, tenant).await.unwrap();
    assert_eq!(root, root_of(tenant));
    OrgTree::insert(&write, tenant, a, root, 8).await.unwrap();
    OrgTree::insert(&write, tenant, b, root, 8).await.unwrap();
    OrgTree::insert(&write, tenant, a1, a, 8).await.unwrap();
    write.commit().await.unwrap();
    Tree { root, a, b, a1 }
}

/// Một request của `who` (`If-Match: *` cho mọi lệnh ghi), trả (mã, thân JSON).
pub(crate) async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request =
        app.request(method, &format!("/api/v1/content{uri}")).token(who).header("if-match", "*");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

/// `POST` phải thành công (201 / 200), trả `data.id` (hay cả `data`).
pub(crate) async fn made(app: &TestApp, uri: &str, who: &str, body: Value) -> Value {
    let (status, answer) = call(app, "POST", uri, who, Some(body)).await;
    assert!(status == StatusCode::CREATED || status == StatusCode::OK, "{uri}: {status} {answer}");
    answer["data"].clone()
}

pub(crate) fn id(value: &Value) -> String {
    value["id"].as_str().unwrap().to_owned()
}

/// Mục nháp của `who` ở nút `org` (`None`: nút mặc định), trả cả `data`.
pub(crate) async fn entry(
    app: &TestApp,
    who: &str,
    org: Option<OrgId>,
    kind: &str,
    title: &str,
    slug: &str,
) -> Value {
    let mut body = json!({"kind": kind, "locale": "vi", "title": title, "slug": slug});
    if let Some(org) = org {
        body["org_id"] = json!(org.as_uuid());
    }
    made(app, "/entries", who, body).await
}

pub(crate) async fn publish(app: &TestApp, who: &str, id: &str) {
    let (status, answer) = call(app, "POST", &format!("/entries/{id}/publish"), who, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

fn names(page: &Value, field: &str) -> Vec<String> {
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[field].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn nhanh_anh_em_khong_thay_nhau() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        // Dữ liệu của nhánh A, do `north` tạo (nút ghi rõ hay nút mặc định).
        let post = entry(&app, "north", Some(tree.a), "post", &format!("Bài {MARKER}"), "bai-a").await;
        assert_eq!(post["org_id"], json!(tree.a.as_uuid()));
        let post = id(&post);
        let deep = entry(&app, "north", Some(tree.a1), "page", &format!("Trang {MARKER}"), "trang-a1").await;
        assert_eq!(deep["org_id"], json!(tree.a1.as_uuid()));
        // Chỉ có quyền ở một nút (A): bỏ trống `org_id` thì mục vào A.
        let default = entry(&app, "north", None, "post", &format!("Mặc định {MARKER}"), "mac-dinh").await;
        assert_eq!(default["org_id"], json!(tree.a.as_uuid()));
        let term = made(
            &app,
            "/terms",
            "north",
            json!({"kind": "tag", "translations": [{"locale": "vi", "name": format!("Thẻ {MARKER}"), "slug": "the-a"}]}),
        )
        .await;
        assert_eq!(term["org_id"], json!(tree.a.as_uuid()));
        let term = id(&term);
        let author = id(&made(&app, "/authors", "north", json!({"name": format!("Tác giả {MARKER}"), "slug": "tac-gia-a"})).await);
        call(&app, "PUT", &format!("/entries/{post}/terms"), "north", Some(json!({"term_ids": [term]}))).await;
        call(&app, "PUT", &format!("/entries/{post}/authors"), "north", Some(json!({"author_ids": [author]}))).await;
        let translation = id(&made(&app, &format!("/entries/{post}/translations"), "north", json!({"locale": "en", "title": format!("Post {MARKER}"), "slug": "post-a"})).await);
        made(&app, &format!("/entries/{post}/revisions"), "north", json!({})).await;
        let run_at = json!(autoxide_kernel::time::Timestamp::now() + autoxide_kernel::time::Duration::from_secs(86_400));
        let schedule = id(&made(&app, &format!("/entries/{post}/schedules"), "north", json!({"action": "publish", "run_at": run_at})).await);
        made(&app, &format!("/entries/{post}/request-review"), "north", json!({})).await;
        let redirect = id(&made(&app, "/redirects", "north", json!({"from_path": "/cu-a", "to_url": format!("/{MARKER}")})).await);
        let placement = made(&app, "/placements", "north", json!({"key": "home.hero", "name": format!("Vị trí {MARKER}")})).await;
        assert_eq!(placement["org_id"], json!(tree.a.as_uuid()));
        let org_a = tree.a.as_uuid();
        let banner = id(&made(&app, &format!("/placements/home.hero/banners?org_id={org_a}"), "north", json!({"title": format!("Banner {MARKER}")})).await);

        // `south` (nhánh B): danh sách rỗng, đếm 0, tìm không thấy.
        for uri in ["/entries?count=true", &format!("/entries?q={MARKER}"), "/terms", "/authors", "/redirects", "/placements", "/schedules", "/reviews"] {
            let (status, page) = call(&app, "GET", uri, "south", None).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {page}");
            assert_eq!(page["data"], json!([]), "{uri}: {page}");
        }
        let (_, counted) = call(&app, "GET", "/entries?count=true", "south", None).await;
        assert_eq!(counted["pagination"]["total"], json!(0), "{counted}");
        // Theo id: 404 như không có — đọc, sửa, xoá, đăng, và mọi thứ con của mục.
        let hidden = [
            ("GET", format!("/entries/{post}"), None),
            ("PATCH", format!("/entries/{post}"), Some(json!({"title": "x"}))),
            ("DELETE", format!("/entries/{post}"), None),
            ("POST", format!("/entries/{post}/publish"), None),
            ("POST", format!("/entries/{post}/move"), Some(json!({"parent_id": null}))),
            ("GET", format!("/entries/{post}/translations"), None),
            ("POST", format!("/entries/{post}/translations"), Some(json!({"locale": "en"}))),
            ("GET", format!("/entries/{post}/revisions"), None),
            ("POST", format!("/entries/{post}/revisions"), Some(json!({}))),
            ("GET", format!("/entries/{post}/schedules"), None),
            ("GET", format!("/entries/{post}/schedules/{schedule}"), None),
            ("POST", format!("/entries/{post}/schedules/{schedule}/cancel"), None),
            ("POST", format!("/entries/{post}/translations/detach"), None),
            ("DELETE", format!("/entries/{post}/request-review"), None),
            ("GET", format!("/entries/{post}/terms"), None),
            ("PUT", format!("/entries/{post}/terms"), Some(json!({"term_ids": []}))),
            ("GET", format!("/entries/{post}/authors"), None),
            ("GET", format!("/entries/{post}/seo"), None),
            ("PUT", format!("/entries/{post}/seo"), Some(json!({}))),
            ("GET", format!("/entries/{post}/ai"), None),
            ("POST", format!("/entries/{post}/preview-token"), None),
            ("GET", format!("/terms/{term}"), None),
            ("DELETE", format!("/terms/{term}"), None),
            ("GET", format!("/authors/{author}"), None),
            ("DELETE", format!("/authors/{author}"), None),
            ("GET", format!("/redirects/{redirect}"), None),
            ("DELETE", format!("/redirects/{redirect}"), None),
            ("GET", format!("/placements/home.hero?org_id={org_a}"), None),
            ("GET", format!("/placements/home.hero/banners?org_id={org_a}"), None),
            ("GET", format!("/banners/{banner}"), None),
            ("DELETE", format!("/banners/{banner}"), None),
            ("GET", format!("/entries/{translation}"), None),
        ];
        for (method, uri, body) in hidden {
            let (status, problem) = call(&app, method, &uri, "south", body).await;
            assert!(
                status == StatusCode::NOT_FOUND || status == StatusCode::SERVICE_UNAVAILABLE,
                "{method} {uri}: {status} {problem}"
            );
        }
        // Đọc được nhưng không ghi được: 403 (không giả vờ không có).
        let (status, problem) =
            call(&app, "PATCH", &format!("/entries/{post}"), "unit", Some(json!({"title": "x"}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        // `unit` (đúng nút A) không thấy nút con A1.
        let (_, page) = call(&app, "GET", "/entries?kind=page", "unit", None).await;
        assert_eq!(page["data"], json!([]), "{page}");
        // Tạo ở nút ngoài phạm vi: 403 `org_out_of_scope`.
        let body = json!({"kind": "post", "locale": "vi", "title": "Lạc", "org_id": tree.a.as_uuid()});
        let (status, problem) = call(&app, "POST", "/entries", "south", Some(body)).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some("org_out_of_scope")), "{problem}");
        // Toàn khách thấy hết; `north` thấy cả A1 (nhánh).
        let (_, page) = call(&app, "GET", "/entries?order=asc", "boss", None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 4, "{page}");
        let (_, page) = call(&app, "GET", "/entries?kind=page", "north", None).await;
        assert_eq!(names(&page, "slug"), ["trang-a1"]);
        let (_, page) = call(&app, "GET", &format!("/entries?org_id={}", tree.a1.as_uuid()), "boss", None).await;
        assert_eq!(names(&page, "slug"), ["trang-a1"], "lọc đúng nút");

        // Dò rò rỉ: mọi GET và tool chỉ đọc, người của B, với các id của A.
        let seeded = [
            ("id", post.clone()),
            ("id", translation.clone()),
            ("id", term.clone()),
            ("id", author.clone()),
            ("id", redirect.clone()),
            ("id", banner.clone()),
            ("schedule_id", schedule.clone()),
        ];
        let leaks = branch_leak_check(&app, "south", MARKER, &seeded).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Mục ở nút X chỉ gắn chuyên mục / thẻ, tác giả của X hay nút trên nó; trang cha phải cùng nút; thứ của nhánh khác báo
/// như không có.
#[tokio::test]
async fn gan_chi_thu_thay_duoc_tu_nut_cua_muc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let tag = |slug: &str| json!({"kind": "tag", "translations": [{"locale": "vi", "name": slug, "slug": slug}]});
        let shared = id(&made(&app, "/terms", "boss", tag("chung")).await);
        let of_b = id(&made(&app, "/terms", "south", tag("cua-b")).await);
        let post = id(&entry(&app, "north", Some(tree.a1), "post", "Bài", "bai").await);
        let (status, _) =
            call(&app, "PUT", &format!("/entries/{post}/terms"), "boss", Some(json!({"term_ids": [shared]}))).await;
        assert_eq!(status, StatusCode::OK, "thẻ của gốc gắn được vào bài ở A1");
        let (status, problem) =
            call(&app, "PUT", &format!("/entries/{post}/terms"), "boss", Some(json!({"term_ids": [of_b]}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "thẻ của B: {problem}");
        let author_b = id(&made(&app, "/authors", "south", json!({"name": "B", "slug": "tac-gia-b"})).await);
        let (status, _) =
            call(&app, "PUT", &format!("/entries/{post}/authors"), "boss", Some(json!({"author_ids": [author_b]}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "tác giả của B");
        // Trang cha ở nút khác: như không có.
        let parent = id(&entry(&app, "boss", Some(tree.root), "page", "Gốc", "goc").await);
        let body = json!({"kind": "page", "locale": "vi", "title": "Con", "parent_id": parent, "org_id": tree.a.as_uuid()});
        let (status, problem) = call(&app, "POST", "/entries", "north", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        // Chuyên mục con chỉ dưới chuyên mục của nút mình hay nút trên.
        let category = |slug: &str, parent: &str| json!({"kind": "category", "parent_id": parent, "translations": [{"locale": "vi", "name": slug, "slug": slug}]});
        let root_category = id(&made(&app, "/terms", "boss", json!({"kind": "category", "translations": [{"locale": "vi", "name": "Tin", "slug": "tin"}]})).await);
        made(&app, "/terms", "north", category("tin-a", &root_category)).await;
        let b_category = id(&made(&app, "/terms", "south", json!({"kind": "category", "translations": [{"locale": "vi", "name": "Tin B", "slug": "tin-b"}]})).await);
        let (status, problem) = call(&app, "POST", "/terms", "north", Some(category("lac", &b_category))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        // Chuyển hướng tự động của mục nhánh B không bị người nhánh A ghi đè bằng chuyển hướng tay.
        let page_b = id(&entry(&app, "south", None, "page", "B", "trang-b").await);
        publish(&app, "south", &page_b).await;
        call(&app, "PATCH", &format!("/entries/{page_b}"), "south", Some(json!({"slug": "trang-b-moi"}))).await;
        publish(&app, "south", &page_b).await;
        let (status, problem) = call(&app, "POST", "/redirects", "north", Some(json!({"from_path": "/trang-b", "to_url": "/khac"}))).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("content.redirect_exists")), "{problem}");
        // Đăng vào địa chỉ còn chuyển hướng tự động của nhánh B: không xoá ngầm chuyển hướng của B, báo địa chỉ đã có
        // website khác dùng.
        let page_a = id(&entry(&app, "north", None, "page", "A", "trang-b").await);
        let (status, problem) = call(&app, "POST", &format!("/entries/{page_a}/publish"), "north", None).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("content.path_reserved")), "{problem}");
        // Chuyển hướng tay của B (A không xem được) chặn địa chỉ: cùng mã, không lộ chi tiết.
        made(&app, "/redirects", "south", json!({"from_path": "/gioi-thieu", "to_url": "/khac"})).await;
        let about = id(&entry(&app, "north", None, "page", "Giới thiệu", "gioi-thieu").await);
        let (status, problem) = call(&app, "POST", &format!("/entries/{about}/publish"), "north", None).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("content.path_reserved")), "{problem}");
    })
    .await
    .unwrap();
}

/// Tool MCP đi cùng service với REST: người nhánh B không sửa / đăng / xoá / gắn được mục của A qua MCP, còn người nhánh
/// A thì được; tạo nháp qua MCP vào nút của người gọi.
#[tokio::test]
async fn tool_mcp_cung_luat_nhanh() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let post = id(&entry(&app, "north", Some(tree.a), "post", "Bài A", "bai-a").await);
        let south = app.mcp("south").await.unwrap();
        for (name, args) in [
            ("content.get_entry", json!({"id": post})),
            ("content.update_entry", json!({"id": post, "version": "*", "title": "x"})),
            ("content.publish", json!({"id": post, "version": "*"})),
            ("content.delete_entry", json!({"id": post, "version": "*"})),
            ("content.set_entry_terms", json!({"id": post, "version": "*", "term_ids": []})),
            ("content.list_revisions", json!({"id": post})),
        ] {
            let answer = south.call_tool(autoxide_testkit::tool(name, args)).await;
            let failed = answer.as_ref().map_or(true, |answer| answer.is_error == Some(true));
            assert!(failed, "{name}: {answer:?}");
        }
        let north = app.mcp("north").await.unwrap();
        let answer = north
            .call_tool(autoxide_testkit::tool(
                "content.update_entry",
                json!({"id": post, "version": "*", "title": "Mới"}),
            ))
            .await
            .unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        let made = north
            .call_tool(autoxide_testkit::tool(
                "content.create_draft",
                json!({"kind": "post", "title": "Nháp MCP"}),
            ))
            .await
            .unwrap();
        let made = made.structured_content.unwrap();
        assert_eq!(made["data"]["org_id"], json!(tree.a.as_uuid()), "{made}");
    })
    .await
    .unwrap();
}

/// Migration m0013 lùi rồi nâng trên dữ liệu có sẵn: mọi dòng cũ về nút gốc (dữ liệu của cả khách), không mất dòng nào,
/// website một-site (không `site`) vẫn thấy như trước.
#[tokio::test]
async fn migration_gan_nut_goc_cho_du_lieu_cu() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let post = id(&entry(&app, "north", Some(tree.a), "post", "Bài", "bai").await);
        publish(&app, "north", &post).await;
        let tag =
            json!({"kind": "tag", "translations": [{"locale": "vi", "name": "T", "slug": "t"}]});
        made(&app, "/terms", "north", tag).await;
        made(&app, "/authors", "north", json!({"name": "Tác giả"})).await;
        made(&app, "/redirects", "north", json!({"from_path": "/cu", "to_url": "/moi"})).await;
        made(&app, "/placements", "north", json!({"key": "home.hero", "name": "Vị trí"})).await;
        let draft = id(&entry(&app, "north", Some(tree.a), "post", "Nháp", "nhap").await);
        made(&app, &format!("/entries/{draft}/request-review"), "north", json!({})).await;
        crate::support_tests::redo_from(&app, "m0013_org").await;
        let root = json!(tree.root.as_uuid());
        for uri in ["/entries", "/terms", "/authors", "/redirects", "/placements"] {
            let (status, page) = call(&app, "GET", uri, "boss", None).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {page}");
            let rows = page["data"].as_array().unwrap();
            assert!(!rows.is_empty(), "{uri}: {page}");
            assert!(rows.iter().all(|row| row["org_id"] == root), "{uri}: {page}");
        }
        let (_, reviews) = call(&app, "GET", "/reviews", "boss", None).await;
        assert_eq!(reviews["data"].as_array().unwrap().len(), 1, "{reviews}");
        let answer = app.get("/api/v1/content/public/entries?locale=vi").send().await.unwrap();
        assert_eq!(answer.json()["data"][0]["slug"], "bai");
    })
    .await
    .unwrap();
}

/// Event của một thứ thuộc nút nào thì nêu nút đó (`org_id`): webhook và nhật ký của nhánh chỉ nhận event qua trường này.
/// `Outbox::record` từ chối event thiếu nó, nên mọi lệnh ghi khác trong test của module cũng kiểm luôn điều này.
#[tokio::test]
async fn event_neu_nut_cua_no() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let post = id(&entry(&app, "north", Some(tree.a), "post", "Bài A", "bai-a").await);
        publish(&app, "north", &post).await;
        let author = id(&made(&app, "/authors", "north", json!({"name": "Của A"})).await);
        let uri = format!("/entries/{post}/authors");
        call(&app, "PUT", &uri, "north", Some(json!({"author_ids": [author]}))).await;
        let unit = json!(tree.a.as_uuid());
        for (name, pointer) in [
            ("content.entry_created", "/after/org_id"),
            ("content.entry_published", "/after/org_id"),
            ("content.author_created", "/after/org_id"),
            ("content.entry_authors_set", "/org_id"),
        ] {
            let sent = crate::publish_tests::payloads(&app, name).await;
            assert_eq!(sent[0].pointer(pointer), Some(&unit), "{name}: {}", sent[0]);
        }
    })
    .await
    .unwrap();
}
