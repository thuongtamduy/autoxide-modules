//! Chuyển mục sang nút tổ chức (website) khác (`transfer.rs`): website cũ / mới, quyền ở cả hai nút, nhóm bản dịch và
//! cây trang đi cùng, thứ chặn việc chuyển, nhãn AI, chạy đồng thời — REST và MCP. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::{ActorKind, Grant, Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, branch_leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{ALL, Tree, call, entry, id, made, plant, publish};
use crate::publish_tests::payloads;
use crate::tests::events;

fn grants(names: &[&str], orgs: &[OrgId]) -> Vec<(String, Grant)> {
    let each = |name: &&str| orgs.iter().map(|org| ((*name).to_owned(), *org)).collect::<Vec<_>>();
    names.iter().flat_map(each).map(|(name, org)| (name, Grant::new(org, Scope::Subtree))).collect()
}

/// Cây gốc → A, B; A → A1. `boss`: toàn khách; `north`: mọi quyền ở A; `south`: ở B; `both`: ở A và B; `writer`: viết ở
/// A và B nhưng chỉ đăng ở A; `reader`: đọc A, mọi quyền ở B; `bot`: agent, mọi quyền ở A và B.
async fn app(test: &TestDatabase) -> (TestApp, Tree) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let (a, b, a1) = (org(), org(), org());
    let person = |user: u128, grants: Vec<(String, Grant)>| {
        Principal::with_grants(Uuid::from_u128(user), grants)
    };
    let mut writer = grants(&["content.read", "content.write"], &[a, b]);
    writer.extend(grants(&["content.publish"], &[a]));
    let mut reader = grants(&ALL, &[b]);
    reader.retain(|(name, _)| name != "content.read");
    reader.extend(grants(&["content.read"], &[a, b]));
    let mut boss = ALL.to_vec();
    boss.push("kernel.settings.manage");
    let app = TestApp::builder(test)
        .user("boss", 1, &boss)
        .principal("north", person(2, grants(&ALL, &[a])))
        .principal("south", person(3, grants(&ALL, &[b])))
        .principal("both", person(4, grants(&ALL, &[a, b])))
        .principal("writer", person(5, writer))
        .principal("reader", person(6, reader))
        .principal("author", person(8, grants(&["content.read", "content.write_own"], &[a, b])))
        .principal(
            "bot",
            person(7, grants(&ALL, &[a, b]))
                .via_api_key(Uuid::from_u128(70))
                .with_actor_kind(ActorKind::Agent),
        )
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tree = plant(&app, a, b, a1).await;
    let sites = json!({
        "a": {"org_id": a.as_uuid()}, "a1": {"org_id": a1.as_uuid()}, "b": {"org_id": b.as_uuid()},
    });
    for (name, value) in [
        ("content.site_url", "https://example.com".to_owned()),
        ("content.sites", sites.to_string()),
    ] {
        let uri = format!("/api/v1/kernel/settings/{name}");
        let answer =
            app.put(&uri).token("boss").json(json!({"value": value})).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    }
    (app, tree)
}

async fn transfer(app: &TestApp, who: &str, id: &str, org: OrgId) -> (StatusCode, Value) {
    let body = json!({"org_id": org.as_uuid()});
    call(app, "POST", &format!("/entries/{id}/transfer"), who, Some(body)).await
}

/// Chuyển phải thành công, trả mục.
async fn moved(app: &TestApp, who: &str, id: &str, org: OrgId) -> Value {
    let (status, answer) = transfer(app, who, id, org).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["data"]["org_id"], json!(org.as_uuid()));
    answer["data"].clone()
}

/// Chuyển phải bị từ chối 409 với mã `code`; trả thân lỗi.
async fn refused(app: &TestApp, who: &str, id: &str, org: OrgId, code: &str) -> Value {
    let (status, problem) = transfer(app, who, id, org).await;
    assert_eq!((status, &problem["code"]), (StatusCode::CONFLICT, &json!(code)), "{problem}");
    problem
}

async fn read(app: &TestApp, id: &str) -> Value {
    let (status, answer) = call(app, "GET", &format!("/entries/{id}"), "boss", None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["data"].clone()
}

async fn unit_of(app: &TestApp, id: &str) -> Value {
    read(app, id).await["org_id"].clone()
}

/// `GET` công khai: (mã, thân chữ).
async fn fetch(app: &TestApp, uri: &str) -> (StatusCode, String) {
    let answer = app.get(&format!("/api/v1/content/public{uri}")).send().await.unwrap();
    (answer.status_code(), answer.text())
}

async fn resolve(app: &TestApp, site: &str, path: &str) -> (StatusCode, Value) {
    let (status, body) = fetch(app, &format!("/resolve?locale=vi&path={path}&site={site}")).await;
    (status, serde_json::from_str(&body).unwrap())
}

async fn patch(app: &TestApp, who: &str, id: &str, body: Value) {
    let (status, answer) = call(app, "PATCH", &format!("/entries/{id}"), who, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

async fn page(app: &TestApp, org: OrgId, parent: Option<&str>, slug: &str) -> String {
    let body = json!({
        "kind": "page", "locale": "vi", "title": slug, "slug": slug, "parent_id": parent,
        "org_id": org.as_uuid(),
    });
    id(&made(app, "/entries", "boss", body).await)
}

async fn translate(app: &TestApp, of: &str, slug: &str) -> String {
    let body = json!({"locale": "en", "title": slug, "slug": slug});
    id(&made(app, &format!("/entries/{of}/translations"), "boss", body).await)
}

/// Bài đang đăng rời website A sang B: danh sách, địa chỉ, sitemap, feed, chuyển hướng của địa chỉ cũ đều theo; địa chỉ
/// không đổi; người của A thôi thấy, người của B thấy; dữ liệu chép nút (bản đăng, chờ duyệt, lịch cũ) đi cùng.
#[tokio::test]
async fn bai_dang_dang_roi_website_cu_sang_website_moi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let post = id(&entry(&app, "north", Some(tree.a), "post", "Bài mau-rieng", "cu").await);
        publish(&app, "north", &post).await;
        patch(&app, "north", &post, json!({"slug": "moi"})).await;
        publish(&app, "north", &post).await;
        // Một lịch đã huỷ và một yêu cầu duyệt.
        let run_at = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_secs(86_400);
        let body = json!({"action": "unpublish", "run_at": run_at});
        let schedule = id(&made(&app, &format!("/entries/{post}/schedules"), "north", body).await);
        let problem = refused(&app, "both", &post, tree.b, "content.transfer_has_schedule").await;
        assert!(problem["detail"].as_str().unwrap().contains(&schedule), "{problem}");
        let cancel = format!("/entries/{post}/schedules/{schedule}/cancel");
        made(&app, &cancel, "north", json!({})).await;
        patch(&app, "north", &post, json!({"excerpt": "Sửa thêm"})).await;
        made(&app, &format!("/entries/{post}/request-review"), "north", json!({})).await;

        assert_eq!(resolve(&app, "a", "/bai-viet/moi").await.0, StatusCode::OK);
        assert_eq!(resolve(&app, "b", "/bai-viet/moi").await.0, StatusCode::NOT_FOUND);
        let before = read(&app, &post).await;
        let names = events(&app).await.len();
        let after = moved(&app, "both", &post, tree.b).await;
        assert_ne!(after["version"], before["version"]);
        for field in ["slug", "path", "status", "title", "published_at", "has_unpublished_changes"]
        {
            assert_eq!(after[field], before[field], "{field}");
        }
        assert_eq!(read(&app, &post).await, after);
        assert_eq!(events(&app).await[names..], ["content.entry_transferred"]);
        // Website xoá cache theo event: nút cũ, nút mới, địa chỉ đang đăng.
        let told = json!({
            "entry_id": post, "kind": "post", "locale": "vi", "status": "published",
            "previous_org_id": tree.a.as_uuid(), "org_id": tree.b.as_uuid(),
            "published_path": "/moi", "requested_entry_id": post,
        });
        assert_eq!(payloads(&app, "content.entry_transferred").await, [told]);

        // Website: A thôi thấy, B thấy; địa chỉ cũ chuyển hướng trên B.
        assert_eq!(resolve(&app, "a", "/bai-viet/moi").await.0, StatusCode::NOT_FOUND);
        assert_eq!(resolve(&app, "a", "/bai-viet/cu").await.0, StatusCode::NOT_FOUND);
        let (status, found) = resolve(&app, "b", "/bai-viet/moi").await;
        assert_eq!((status, &found["data"]["entry"]["id"]), (StatusCode::OK, &json!(post)));
        let (_, old) = resolve(&app, "b", "/bai-viet/cu").await;
        assert_eq!(old["data"]["redirect"]["location"], "/bai-viet/moi");
        for file in ["/sitemap.xml?", "/feed.xml?locale=vi&", "/entries?locale=vi&"] {
            let (_, a) = fetch(&app, &format!("{file}site=a")).await;
            let (_, b) = fetch(&app, &format!("{file}site=b")).await;
            assert!(!a.contains("moi") && b.contains("moi"), "{file}\n{a}\n{b}");
        }

        // Quản trị: `north` hết thấy (kể cả danh sách chờ duyệt, lịch, chuyển hướng), `south` thấy và làm tiếp được.
        for uri in ["/entries", "/reviews", "/schedules", "/redirects"] {
            let (_, of_a) = call(&app, "GET", uri, "north", None).await;
            let (_, of_b) = call(&app, "GET", uri, "south", None).await;
            let rows = |page: &Value| page["data"].as_array().unwrap().len();
            assert_eq!((rows(&of_a), rows(&of_b)), (0, 1), "{uri}: {of_a} {of_b}");
        }
        let seeded = [("id", post.clone()), ("schedule_id", schedule.clone())];
        let leaks = branch_leak_check(&app, "north", "mau-rieng", &seeded).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        let (status, _) = transfer(&app, "north", &post, tree.a).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "người của A không kéo lại được");
        // `south` không có quyền gì ở A vẫn gỡ rồi đăng lại được ở đúng địa chỉ (chuyển hướng tự động đã theo sang B).
        let (status, answer) =
            call(&app, "POST", &format!("/entries/{post}/unpublish"), "south", None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        publish(&app, "south", &post).await;

        // Lên nút gốc: mọi website thấy; về lại đúng nút: không đổi gì.
        let shared = moved(&app, "boss", &post, tree.root).await;
        for site in ["a", "a1", "b"] {
            assert_eq!(resolve(&app, site, "/bai-viet/moi").await.0, StatusCode::OK, "{site}");
        }
        let count = events(&app).await.len();
        assert_eq!(moved(&app, "boss", &post, tree.root).await["version"], shared["version"]);
        assert_eq!(events(&app).await.len(), count);
    })
    .await
    .unwrap();
}

/// Cần quyền ghi ở cả hai nút; bài đang đăng cần cả quyền đăng ở cả hai. Ngoài phạm vi đọc: 404; nút không có, nút của
/// khách khác: như nút ngoài phạm vi. Phiên bản cũ: 412.
#[tokio::test]
async fn can_quyen_o_ca_hai_nut() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let post = id(&entry(&app, "north", Some(tree.a), "post", "Bài", "bai").await);
        let nowhere = OrgId::from_uuid(Uuid::now_v7());
        for (who, org, expected, code) in [
            ("north", tree.b, StatusCode::FORBIDDEN, "org_out_of_scope"),
            ("reader", tree.b, StatusCode::FORBIDDEN, "org_out_of_scope"),
            ("south", tree.b, StatusCode::NOT_FOUND, "content.entry_not_found"),
            ("both", tree.root, StatusCode::FORBIDDEN, "org_out_of_scope"),
            ("boss", nowhere, StatusCode::FORBIDDEN, "org_out_of_scope"),
        ] {
            let (status, problem) = transfer(&app, who, &post, org).await;
            assert_eq!((status, &problem["code"]), (expected, &json!(code)), "{who}: {problem}");
        }
        // Mục của chính mình mà chỉ có `content.write_own` ở cả hai nút: không đủ.
        let own = id(&entry(&app, "author", Some(tree.a), "post", "Của mình", "cua-minh").await);
        let (status, problem) = transfer(&app, "author", &own, tree.b).await;
        assert_eq!(
            (status, &problem["code"]),
            (StatusCode::FORBIDDEN, &json!("permission_denied"))
        );
        // Nút đích đang khoá.
        let freeze = async |writable: bool| {
            let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            let tenant = app.default_tenant().id();
            OrgTree::set_writable(&write, tenant, tree.b, writable).await.unwrap();
            write.commit().await.unwrap();
        };
        freeze(false).await;
        let (status, problem) = transfer(&app, "both", &post, tree.b).await;
        assert_eq!((status, &problem["code"]), (StatusCode::FORBIDDEN, &json!("org_frozen")));
        freeze(true).await;
        assert_eq!(unit_of(&app, &post).await, json!(tree.a.as_uuid()));
        // Nháp: quyền viết ở cả hai là đủ. Đang đăng: `writer` không đăng được ở B, cả hai chiều.
        moved(&app, "writer", &post, tree.b).await;
        moved(&app, "writer", &post, tree.a).await;
        publish(&app, "north", &post).await;
        let (status, problem) = transfer(&app, "writer", &post, tree.b).await;
        assert_eq!((status, &problem["code"]), (StatusCode::FORBIDDEN, &json!("org_out_of_scope")));
        moved(&app, "both", &post, tree.b).await;
        let (status, problem) = transfer(&app, "writer", &post, tree.a).await;
        assert_eq!((status, &problem["code"]), (StatusCode::FORBIDDEN, &json!("org_out_of_scope")));
        // Trong nhánh của mình: `north` chuyển A ↔ A1 được.
        let own = id(&entry(&app, "north", Some(tree.a), "post", "Riêng", "rieng").await);
        moved(&app, "north", &own, tree.a1).await;

        let uri = format!("/api/v1/content/entries/{own}/transfer");
        let send = async |version: Option<&str>| {
            let mut request =
                app.post(&uri).token("north").json(json!({"org_id": tree.a.as_uuid()}));
            if let Some(version) = version {
                request = request.header("if-match", version);
            }
            request.send().await.unwrap().status_code()
        };
        assert_eq!(send(None).await, StatusCode::PRECONDITION_REQUIRED);
        assert_eq!(send(Some("\"1\"")).await, StatusCode::PRECONDITION_FAILED);
        assert_eq!(unit_of(&app, &own).await, json!(tree.a1.as_uuid()));
    })
    .await
    .unwrap();
}

/// Bản dịch và trang con (kèm bản dịch của chúng) đi cùng, mỗi mục một event; địa chỉ giữ nguyên. Trang còn trang cha ở
/// lại — của chính nó hay của một bản dịch — thì bị chặn.
#[tokio::test]
async fn ban_dich_va_trang_con_di_cung() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let top = page(&app, tree.a, None, "ve").await;
        let child = page(&app, tree.a, Some(&top), "doi").await;
        let leaf = page(&app, tree.a, Some(&child), "nhom").await;
        let top_en = translate(&app, &top, "about").await;
        let child_en = translate(&app, &child, "team").await;
        let other = page(&app, tree.a, None, "khac").await;
        for page in [&top, &child, &top_en] {
            publish(&app, "boss", page).await;
        }
        let problem = refused(&app, "both", &child, tree.b, "content.transfer_has_parent").await;
        assert!(problem["detail"].as_str().unwrap().contains(&top), "{problem}");
        // Bản dịch của mục nằm dưới một trang không đi cùng.
        let lone = page(&app, tree.a, None, "le").await;
        let lone_en = translate(&app, &lone, "lone").await;
        let other_en = translate(&app, &other, "other").await;
        let body = json!({"parent_id": other_en});
        let (status, answer) =
            call(&app, "POST", &format!("/entries/{lone_en}/move"), "boss", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        refused(&app, "both", &lone, tree.b, "content.transfer_has_parent").await;
        assert_eq!(unit_of(&app, &lone).await, json!(tree.a.as_uuid()));

        let count = events(&app).await.len();
        moved(&app, "both", &top_en, tree.b).await;
        for page in [&top, &child, &leaf, &top_en, &child_en] {
            assert_eq!(unit_of(&app, page).await, json!(tree.b.as_uuid()));
        }
        assert_eq!(unit_of(&app, &other).await, json!(tree.a.as_uuid()));
        assert_eq!(events(&app).await[count..], ["content.entry_transferred"; 5]);
        assert_eq!(resolve(&app, "a", "/ve/doi").await.0, StatusCode::NOT_FOUND);
        let (status, found) = resolve(&app, "b", "/ve/doi").await;
        assert_eq!(status, StatusCode::OK, "{found}");
        let (_, found) = resolve(&app, "b", "/ve").await;
        assert_eq!(found["data"]["entry"]["translations"][0]["path"], "/about");
        // Cây còn dùng được ở nút mới: tạo trang con bằng quyền của B.
        let body = json!({"kind": "page", "locale": "vi", "title": "Con", "parent_id": top, "org_id": tree.b.as_uuid()});
        made(&app, "/entries", "south", body).await;
    })
    .await
    .unwrap();
}

/// Chuyên mục / tác giả mà nút mới không thấy: 409 nêu id, không gỡ ngầm; của nút gốc thì giữ. Chuyển hướng tay ở website
/// đích đang dùng địa chỉ: 409; ở website cũ thì không cản và có tác dụng ngay khi bài rời đi.
#[tokio::test]
async fn thu_gan_voi_bai_va_chuyen_huong_tay() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let tag = |slug: &str| json!({"kind": "tag", "translations": [{"locale": "vi", "name": slug, "slug": slug}]});
        let shared = id(&made(&app, "/terms", "boss", tag("chung")).await);
        let of_a = id(&made(&app, "/terms", "north", tag("cua-a")).await);
        let author = id(&made(&app, "/authors", "north", json!({"name": "Của A"})).await);
        let about = page(&app, tree.a, None, "ve").await;
        let set = async |path: &str, body: Value| {
            let uri = format!("/entries/{about}/{path}");
            let (status, answer) = call(&app, "PUT", &uri, "boss", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        };
        set("terms", json!({"term_ids": [shared, of_a]})).await;
        set("authors", json!({"author_ids": [author]})).await;
        publish(&app, "boss", &about).await;
        let code = "content.transfer_links_not_visible";
        let problem = refused(&app, "both", &about, tree.b, code).await;
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.contains(&of_a) && detail.contains(&author) && !detail.contains(&shared), "{detail}");
        // Xuống nút dưới (A1) vẫn thấy hết.
        moved(&app, "north", &about, tree.a1).await;
        moved(&app, "north", &about, tree.a).await;
        set("terms", json!({"term_ids": [shared]})).await;
        refused(&app, "both", &about, tree.b, code).await;
        set("authors", json!({"author_ids": []})).await;

        // Chuyển hướng tay của nút gốc (B cũng dùng) mà người chuyển không xem được: chặn, không nói chi tiết.
        let taken = json!({"from_path": "/ve", "to_url": "/khac"});
        let of_root = id(&made(&app, "/redirects", "boss", taken.clone()).await);
        refused(&app, "both", &about, tree.b, "content.path_reserved").await;
        call(&app, "DELETE", &format!("/redirects/{of_root}"), "boss", None).await;
        // Của chính B, người chuyển xem được.
        let of_b = id(&made(&app, "/redirects", "south", taken.clone()).await);
        refused(&app, "both", &about, tree.b, "content.path_has_redirect").await;
        call(&app, "DELETE", &format!("/redirects/{of_b}"), "south", None).await;
        let away = json!({"from_path": "/ve", "to_url": "https://b.example.com/ve"});
        made(&app, "/redirects", "north", away).await;
        assert_eq!(resolve(&app, "a", "/ve").await.1["data"]["result"], "entry");
        moved(&app, "both", &about, tree.b).await;
        let (_, old) = resolve(&app, "a", "/ve").await;
        assert_eq!(old["data"]["redirect"]["location"], "https://b.example.com/ve");
        assert_eq!(resolve(&app, "b", "/ve").await.1["data"]["result"], "entry");
        assert_eq!(read(&app, &about).await["status"], "published");
        // Địa chỉ chung cả khách: còn chuyển hướng của A thì B gỡ trang rồi không đăng lại được ở đó.
        let (status, _) = call(&app, "POST", &format!("/entries/{about}/unpublish"), "south", None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, problem) = call(&app, "POST", &format!("/entries/{about}/publish"), "south", None).await;
        assert_eq!((status, &problem["code"]), (StatusCode::CONFLICT, &json!("content.path_reserved")));
        let (_, rows) = call(&app, "GET", "/redirects", "north", None).await;
        call(&app, "DELETE", &format!("/redirects/{}", id(&rows["data"][0])), "north", None).await;
        publish(&app, "south", &about).await;
        made(&app, "/redirects", "north", taken).await;
        // Lên gốc: website A sẽ thấy cả bài lẫn chuyển hướng của nó.
        refused(&app, "boss", &about, tree.root, "content.path_has_redirect").await;
    })
    .await
    .unwrap();
}

/// Agent (API key hay qua MCP) chuyển được nháp, nhưng không đưa được bản đang đăng mang nhãn `ai_generated` sang website
/// khác — như khi đăng. Tool cùng luật quyền với REST.
#[tokio::test]
async fn agent_va_tool_mcp() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let post = id(&entry(&app, "bot", Some(tree.a), "post", "Máy viết", "may").await);
        moved(&app, "bot", &post, tree.b).await;
        moved(&app, "bot", &post, tree.a).await;
        publish(&app, "both", &post).await;
        refused(&app, "bot", &post, tree.b, "content.ai_review_required").await;
        let run = async |who: &str, id: &str| {
            let client = app.mcp(who).await.unwrap();
            let args = json!({"id": id, "version": "*", "org_id": tree.b.as_uuid()});
            let answer = client.call_tool(tool("content.transfer_entry", args)).await.unwrap();
            client.cancel().await.unwrap();
            answer.structured_content.unwrap()
        };
        assert_eq!(run("both", &post).await["code"], "content.ai_review_required");
        assert_eq!(unit_of(&app, &post).await, json!(tree.a.as_uuid()));
        moved(&app, "both", &post, tree.b).await;
        let person = id(&entry(&app, "north", Some(tree.a), "post", "Người viết", "nguoi").await);
        publish(&app, "north", &person).await;
        assert_eq!(run("north", &person).await["code"], "org_out_of_scope");
        assert_eq!(run("south", &person).await["code"], "content.entry_not_found");
        assert_eq!(run("both", &person).await["data"]["org_id"], json!(tree.b.as_uuid()));
    })
    .await
    .unwrap();
}

/// Hai người chuyển cùng một bài từ một phiên bản: một người được, người kia 412. Chuyển cùng lúc với tạo bản dịch, đăng,
/// chuyển từ bản dịch khác của nhóm: không kẹt, cuối cùng cả nhóm và mọi bản chép ở một nút.
#[tokio::test]
async fn chuyen_dong_thoi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        for round in 0..4 {
            let slug = format!("bai-{round}");
            let made = entry(&app, "north", Some(tree.a), "post", "Bài", &slug).await;
            let post = id(&made);
            let version = format!("\"{}\"", made["version"].as_str().unwrap());
            let uri = format!("/api/v1/content/entries/{post}/transfer");
            let send = async |org: OrgId| {
                let request = app.post(&uri).token("both").header("if-match", version.as_str());
                let answer = request.json(json!({"org_id": org.as_uuid()})).send().await.unwrap();
                answer.status_code()
            };
            let (first, second) = tokio::join!(send(tree.b), send(tree.a1));
            let mut both = [first, second];
            both.sort_unstable_by_key(|status| status.as_u16());
            assert_eq!(both, [StatusCode::OK, StatusCode::PRECONDITION_FAILED], "{round}");

            let target = if first == StatusCode::OK { tree.a1 } else { tree.b };
            let english = json!({"locale": "en", "title": "P", "slug": format!("post-{round}")});
            let translations = format!("/entries/{post}/translations");
            let publishing = format!("/entries/{post}/publish");
            let (translated, published, transferred) = tokio::join!(
                call(&app, "POST", &translations, "boss", Some(english)),
                call(&app, "POST", &publishing, "boss", None),
                transfer(&app, "boss", &post, target),
            );
            assert_eq!(translated.0, StatusCode::CREATED, "{}", translated.1);
            assert_eq!(published.0, StatusCode::OK, "{}", published.1);
            assert_eq!(transferred.0, StatusCode::OK, "{}", transferred.1);
            let english = id(&translated.1["data"]);
            for member in [&post, &english] {
                assert_eq!(unit_of(&app, member).await, json!(target.as_uuid()), "{round}");
            }
            let site = if target == tree.b { "b" } else { "a1" };
            let (status, _) = resolve(&app, site, &format!("/bai-viet/{slug}")).await;
            assert_eq!(status, StatusCode::OK, "bản đăng cùng nút với mục ({round})");
            // Hai bản dịch của một nhóm, hai lệnh chuyển ngược chiều khoá.
            let (one, two) = tokio::join!(
                transfer(&app, "boss", &post, tree.a),
                transfer(&app, "boss", &english, tree.root),
            );
            assert_eq!((one.0, two.0), (StatusCode::OK, StatusCode::OK), "{} {}", one.1, two.1);
            assert_eq!(unit_of(&app, &post).await, unit_of(&app, &english).await, "{round}");
        }
    })
    .await
    .unwrap();
}

/// Quá [`crate::transfer::FAMILY_MAX`] mục đi cùng: từ chối, không chuyển dở.
#[tokio::test]
async fn nhom_qua_lon_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let top = page(&app, tree.a, None, "goc").await;
        for index in 1..crate::transfer::FAMILY_MAX {
            page(&app, tree.a, Some(&top), &format!("con-{index}")).await;
        }
        moved(&app, "both", &top, tree.b).await;
        page(&app, tree.b, Some(&top), "mot-qua").await;
        refused(&app, "both", &top, tree.a, "content.transfer_too_large").await;
        assert_eq!(unit_of(&app, &top).await, json!(tree.b.as_uuid()));
    })
    .await
    .unwrap();
}

/// Khách khác không chuyển được mục của khách này, và nút của khách khác không phải là đích.
#[tokio::test]
async fn cach_ly_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("mine")
            .tenant("theirs")
            .user_in("mine", "me", 1, &ALL)
            .user_in("theirs", "them", 2, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let mine = entry(&app, "me", None, "post", "Bài", "bai").await;
        let theirs = entry(&app, "them", None, "post", "Bài", "bai").await;
        let unit = |entry: &Value| {
            OrgId::from_uuid(Uuid::parse_str(entry["org_id"].as_str().unwrap()).unwrap())
        };
        let (status, problem) = transfer(&app, "me", &id(&mine), unit(&theirs)).await;
        assert_eq!((status, &problem["code"]), (StatusCode::FORBIDDEN, &json!("org_out_of_scope")));
        let (status, _) = transfer(&app, "them", &id(&mine), unit(&theirs)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Trang đã sang website B mà website A còn chuyển hướng tay ở địa chỉ của nó: B đổi địa chỉ thì bị từ chối (ở địa chỉ cũ
/// không ghi được 301 cho người đọc của B), không mất lặng lẽ; gỡ chuyển hướng đó rồi thì đổi được và có 301. Gỡ trang thì
/// không bị cản.
#[tokio::test]
async fn doi_dia_chi_khi_website_khac_giu_dia_chi_cu() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let about = page(&app, tree.a, None, "ve").await;
        publish(&app, "boss", &about).await;
        let away = json!({"from_path": "/ve", "to_url": "https://b.example.com/ve"});
        let of_a = id(&made(&app, "/redirects", "north", away).await);
        moved(&app, "both", &about, tree.b).await;
        patch(&app, "south", &about, json!({"slug": "ve-moi"})).await;
        let again =
            async || call(&app, "POST", &format!("/entries/{about}/publish"), "south", None).await;
        let (status, problem) = again().await;
        let expected = (StatusCode::CONFLICT, &json!("content.old_path_reserved"));
        assert_eq!((status, &problem["code"]), expected, "{problem}");
        assert_eq!(
            resolve(&app, "b", "/ve").await.1["data"]["result"],
            "entry",
            "bản cũ còn nguyên"
        );

        call(&app, "DELETE", &format!("/redirects/{of_a}"), "north", None).await;
        assert_eq!(again().await.0, StatusCode::OK);
        let (_, old) = resolve(&app, "b", "/ve").await;
        assert_eq!(old["data"]["redirect"]["location"], "/ve-moi", "{old}");

        let block = json!({"from_path": "/ve-moi", "to_url": "/khac"});
        made(&app, "/redirects", "north", block).await;
        let down = call(&app, "POST", &format!("/entries/{about}/unpublish"), "south", None).await;
        assert_eq!(down.0, StatusCode::OK, "{}", down.1);
    })
    .await
    .unwrap();
}
