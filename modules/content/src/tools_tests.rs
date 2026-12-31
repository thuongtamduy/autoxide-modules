//! Test tool MCP ghi (C17): cùng service, permission, mã lỗi với REST — thiếu quyền bị chặn, `version` cũ bị từ chối
//! như 412, bài đang đăng đổi chuyên mục / tác giả cần `content.publish`, cách ly khách. Chạy trên cả SQLite và
//! PostgreSQL như `tests.rs`.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tests::create;

const PUBLISHER: [&str; 5] =
    ["content.read", "content.write", "content.delete", "content.publish", "content.manage"];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;

/// `ada` có mọi quyền; `cam` đọc và viết (không đăng, không xoá, không quản lý); `bob` chỉ đọc.
async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &PUBLISHER)
        .user("bob", BOB, &["content.read"])
        .user("cam", CAM, &["content.read", "content.write"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Gọi tool, trả (có lỗi không, thân có cấu trúc). Tool người gọi không có quyền thì core trả lỗi giao thức
/// (không phải kết quả lỗi): coi như lỗi, thân rỗng.
async fn call(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    match client.call_tool(tool(name, args)).await {
        Ok(answer) => {
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        }
        Err(_) => (true, Value::Null),
    }
}

async fn tool_names(client: &McpClient) -> Vec<String> {
    let tools = client.list_all_tools().await.unwrap();
    tools.iter().map(|t| t.name.to_string()).filter(|n| n.starts_with("content.")).collect()
}

/// Đọc mục qua REST (người chỉ đọc).
async fn read_entry(app: &TestApp, id: &str) -> (StatusCode, Value) {
    let answer =
        app.get(&format!("/api/v1/content/entries/{id}")).token("bob").send().await.unwrap();
    (answer.status_code(), answer.json())
}

async fn new_term(app: &TestApp) -> String {
    let body = json!({"kind": "tag", "translations": [{"locale": "vi", "name": "Thẻ"}]});
    let made = app.post("/api/v1/content/terms").token("ada").json(body).send().await.unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.json());
    made.json()["data"]["id"].as_str().unwrap().to_owned()
}

async fn new_author(app: &TestApp, token: &str, name: &str) -> String {
    let made = app
        .post("/api/v1/content/authors")
        .token(token)
        .json(json!({ "name": name }))
        .send()
        .await
        .unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.json());
    made.json()["data"]["id"].as_str().unwrap().to_owned()
}

/// Thiếu quyền thì tool không hiện; gọi thẳng cũng bị chặn, không ghi được gì.
#[tokio::test]
async fn tool_ghi_thieu_quyen_bi_chan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) =
            create(&app, "ada", json!({"kind": "post", "locale": "vi", "title": "Bài"})).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let version = created["data"]["version"].as_str().unwrap().to_owned();
        let bob = app.mcp("bob").await.unwrap();
        let cam = app.mcp("cam").await.unwrap();
        let ada = app.mcp("ada").await.unwrap();

        let write = ["create_draft", "update_entry", "set_entry_terms", "set_entry_authors"];
        let publish = ["publish", "unpublish", "archive", "unarchive"];
        let names = tool_names(&bob).await;
        for name in write.iter().chain(&publish).chain(&["delete_entry"]) {
            assert!(!names.contains(&format!("content.{name}")), "bob thấy {name}");
        }
        for name in [
            "list_entries",
            "get_entry",
            "list_authors",
            "get_author",
            "get_entry_terms",
            "get_entry_authors",
        ] {
            assert!(names.contains(&format!("content.{name}")), "bob không thấy {name}");
        }
        let names = tool_names(&cam).await;
        for name in write {
            assert!(names.contains(&format!("content.{name}")), "cam không thấy {name}");
        }
        for name in publish.iter().chain(&["delete_entry"]) {
            assert!(!names.contains(&format!("content.{name}")), "cam thấy {name}");
        }
        let names = tool_names(&ada).await;
        for name in write.iter().chain(&publish).chain(&["delete_entry"]) {
            assert!(names.contains(&format!("content.{name}")), "ada không thấy {name}");
        }

        // Gọi thẳng khi thiếu quyền: bị chặn.
        let draft = json!({"kind": "post", "locale": "vi", "title": "Lậu"});
        assert!(call(&bob, "content.create_draft", draft).await.0);
        let change = json!({"id": id, "version": "*", "title": "Đổi"});
        assert!(call(&bob, "content.update_entry", change).await.0);
        for name in publish {
            let (error, _) =
                call(&cam, &format!("content.{name}"), json!({"id": id, "version": "*"})).await;
            assert!(error, "cam gọi được {name}");
        }
        let (error, _) =
            call(&cam, "content.delete_entry", json!({"id": id, "version": "*"})).await;
        assert!(error);
        for (name, list) in [("set_entry_terms", "term_ids"), ("set_entry_authors", "author_ids")] {
            let args = json!({"id": id, "version": "*", list: []});
            let (error, _) = call(&bob, &format!("content.{name}"), args).await;
            assert!(error, "bob gọi được {name}");
        }

        // Mục còn nguyên: cùng phiên bản, vẫn là nháp, không có mục mới.
        let (status, still) = read_entry(&app, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(still["data"]["version"], version.as_str());
        assert_eq!(still["data"]["status"], "draft");
        let listed = app.get("/api/v1/content/entries").token("bob").send().await.unwrap().json();
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
        for client in [bob, cam, ada] {
            client.cancel().await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Cả vòng đời qua tool: tạo nháp → sửa (phiên bản cũ bị từ chối như 412) → đăng → gỡ → lưu trữ → khôi phục → xoá.
/// Lỗi cùng mã với REST.
#[tokio::test]
async fn tool_vong_doi_bai_co_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();

        let (error, made) = call(
            &ada,
            "content.create_draft",
            json!({"kind": "post", "locale": "vi", "title": "Hà Nội mùa thu"}),
        )
        .await;
        assert!(!error, "{made}");
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        let v0 = made["data"]["version"].as_str().unwrap().to_owned();
        assert_eq!(made["data"]["slug"], "ha-noi-mua-thu");
        assert_eq!(made["data"]["status"], "draft");

        // Loại sai, slug trùng: lỗi đầu vào / 409 cùng mã như REST.
        let (error, bad) =
            call(&ada, "content.create_draft", json!({"kind": "note", "title": "X"})).await;
        assert!(error);
        assert_eq!(bad["code"], "validation_failed");
        let dup =
            json!({"kind": "post", "locale": "vi", "title": "Khác", "slug": "ha-noi-mua-thu"});
        let (error, taken) = call(&ada, "content.create_draft", dup.clone()).await;
        let (status, rest) = create(&app, "ada", dup).await;
        assert!(error);
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(taken["code"], rest["code"]);
        assert_eq!(taken["code"], "content.slug_taken");

        // Sửa đúng phiên bản: được, phiên bản đổi.
        let (error, edited) = call(
            &ada,
            "content.update_entry",
            json!({"id": id, "version": v0, "excerpt": "Tóm tắt."}),
        )
        .await;
        assert!(!error, "{edited}");
        let v1 = edited["data"]["version"].as_str().unwrap().to_owned();
        assert_ne!(v1, v0);
        // Phiên bản cũ: từ chối, REST cùng phiên bản đó trả 412; không ghi.
        let (error, stale) =
            call(&ada, "content.update_entry", json!({"id": id, "version": v0, "title": "Ghi đè"}))
                .await;
        assert!(error);
        assert_eq!(stale["code"], "precondition_failed");
        let rest = app
            .patch(&format!("/api/v1/content/entries/{id}"))
            .token("ada")
            .header("if-match", &format!("\"{v0}\""))
            .json(json!({"title": "Ghi đè"}))
            .send()
            .await
            .unwrap();
        assert_eq!(rest.status_code(), StatusCode::PRECONDITION_FAILED);
        // Thiếu hay rỗng `version`: lỗi đầu vào (không phải "đã có người sửa"), không ghi.
        let (error, problem) =
            call(&ada, "content.update_entry", json!({"id": id, "title": "Ghi đè"})).await;
        assert!(error);
        assert_eq!(problem["code"], "invalid_body", "{problem}");
        assert_eq!(problem["errors"][0]["field"], "version", "{problem}");
        for empty in ["", "  "] {
            let args = json!({"id": id, "version": empty, "title": "Ghi đè"});
            let (error, problem) = call(&ada, "content.update_entry", args).await;
            assert!(error);
            assert_eq!(problem["code"], "validation_failed", "{problem}");
        }
        let (_, now) = read_entry(&app, &id).await;
        assert_eq!(now["data"]["title"], "Hà Nội mùa thu");
        assert_eq!(now["data"]["version"], v1.as_str());

        // Mục tạo qua MCP mang nhãn `ai_generated`: tool (agent) không đăng được, phải có người duyệt. Người (REST, có
        // `content.publish`) hạ nhãn thì tool đăng được như mọi mục.
        let (error, blocked) =
            call(&ada, "content.publish", json!({"id": id, "version": v1})).await;
        assert!(error);
        assert_eq!(blocked["code"], "content.ai_review_required");
        let lowered = app
            .put(&format!("/api/v1/content/entries/{id}/ai"))
            .token("ada")
            .header("if-match", &format!("\"{v1}\""))
            .json(json!({"label": "none"}))
            .send()
            .await
            .unwrap();
        assert_eq!(lowered.status_code(), StatusCode::OK, "{}", lowered.json());
        let v1 = lowered.json()["data"]["version"].as_str().unwrap().to_owned();

        // Đăng bằng phiên bản cũ: từ chối; đúng phiên bản: đăng.
        let (error, stale) = call(&ada, "content.publish", json!({"id": id, "version": v0})).await;
        assert!(error);
        assert_eq!(stale["code"], "precondition_failed");
        // `version` dạng có ngoặc kép như `ETag` cũng được nhận.
        let (error, published) =
            call(&ada, "content.publish", json!({"id": id, "version": format!("\"{v1}\"")})).await;
        assert!(!error, "{published}");
        assert_eq!(published["data"]["status"], "published");
        let v2 = published["data"]["version"].as_str().unwrap().to_owned();

        // Lưu trữ khi đã lưu trữ / khôi phục khi chưa lưu trữ: cùng mã 409 như REST.
        let (error, problem) =
            call(&ada, "content.unarchive", json!({"id": id, "version": "*"})).await;
        assert!(error);
        assert_eq!(problem["code"], "content.not_archived");
        let (error, down) = call(&ada, "content.unpublish", json!({"id": id, "version": v2})).await;
        assert!(!error, "{down}");
        assert_eq!(down["data"]["status"], "draft");
        let (error, problem) =
            call(&ada, "content.unpublish", json!({"id": id, "version": "*"})).await;
        assert!(error);
        assert_eq!(problem["code"], "content.not_published");
        let v3 = down["data"]["version"].as_str().unwrap().to_owned();
        let (error, archived) =
            call(&ada, "content.archive", json!({"id": id, "version": v3})).await;
        assert!(!error, "{archived}");
        assert_eq!(archived["data"]["status"], "archived");
        let (error, problem) =
            call(&ada, "content.archive", json!({"id": id, "version": "*"})).await;
        assert!(error);
        assert_eq!(problem["code"], "content.already_archived");
        let v4 = archived["data"]["version"].as_str().unwrap().to_owned();
        let (error, back) = call(&ada, "content.unarchive", json!({"id": id, "version": v4})).await;
        assert!(!error, "{back}");
        assert_eq!(back["data"]["status"], "draft");
        let v5 = back["data"]["version"].as_str().unwrap().to_owned();

        // Xoá: phiên bản cũ bị từ chối; đúng thì xoá, trả `deleted`; xoá lại: không tìm thấy.
        let (error, stale) =
            call(&ada, "content.delete_entry", json!({"id": id, "version": v4})).await;
        assert!(error);
        assert_eq!(stale["code"], "precondition_failed");
        let (error, done) =
            call(&ada, "content.delete_entry", json!({"id": id, "version": v5})).await;
        assert!(!error, "{done}");
        assert_eq!(done["data"]["deleted"], id.as_str());
        assert_eq!(read_entry(&app, &id).await.0, StatusCode::NOT_FOUND);
        let (error, gone) =
            call(&ada, "content.delete_entry", json!({"id": id, "version": "*"})).await;
        assert!(error);
        assert_eq!(gone["code"], "content.entry_not_found");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Bài nháp: `content.write` đủ để đặt chuyên mục / tác giả qua tool. Bài đang đăng: cần thêm `content.publish`
/// (luật C3, service kiểm), như REST. Phiên bản cũ bị từ chối; kết quả trả phiên bản mới của mục.
#[tokio::test]
async fn tool_doi_chuyen_muc_tac_gia_bai_dang_can_quyen_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) =
            create(&app, "ada", json!({"kind": "post", "locale": "vi", "title": "Bài"})).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let v0 = created["data"]["version"].as_str().unwrap().to_owned();
        let term = new_term(&app).await;
        let author = new_author(&app, "ada", "Tác giả").await;
        let cam = app.mcp("cam").await.unwrap();
        let ada = app.mcp("ada").await.unwrap();

        // Bài nháp: `cam` đặt được; kết quả mang phiên bản mới, phiên bản cũ không dùng được nữa.
        let (error, set) = call(
            &cam,
            "content.set_entry_terms",
            json!({"id": id, "version": v0, "term_ids": [term]}),
        )
        .await;
        assert!(!error, "{set}");
        assert_eq!(set["data"]["entry_id"], id.as_str());
        assert_eq!(set["data"]["terms"][0]["id"], term.as_str());
        let v1 = set["data"]["version"].as_str().unwrap().to_owned();
        assert_ne!(v1, v0);
        let (error, stale) = call(
            &cam,
            "content.set_entry_authors",
            json!({"id": id, "version": v0, "author_ids": [author]}),
        )
        .await;
        assert!(error);
        assert_eq!(stale["code"], "precondition_failed");
        let (error, set) = call(
            &cam,
            "content.set_entry_authors",
            json!({"id": id, "version": v1, "author_ids": [author]}),
        )
        .await;
        assert!(!error, "{set}");
        assert_eq!(set["data"]["authors"][0]["id"], author.as_str());
        let v2 = set["data"]["version"].as_str().unwrap().to_owned();
        // Tool đọc trả đúng danh sách hiện tại (để agent đọc trước khi thay cả danh sách).
        let (error, terms) = call(&cam, "content.get_entry_terms", json!({"id": id})).await;
        assert!(!error, "{terms}");
        assert_eq!(terms["data"]["terms"][0]["id"], term.as_str());
        let (error, authors) = call(&cam, "content.get_entry_authors", json!({"id": id})).await;
        assert!(!error, "{authors}");
        assert_eq!(authors["data"]["authors"][0]["id"], author.as_str());
        assert_eq!(read_entry(&app, &id).await.1["data"]["version"], v2.as_str());

        // Đăng; từ đây `cam` bị từ chối (cùng mã như REST), `ada` thì được.
        let (error, published) =
            call(&ada, "content.publish", json!({"id": id, "version": v2})).await;
        assert!(!error, "{published}");
        let v3 = published["data"]["version"].as_str().unwrap().to_owned();
        let (error, problem) =
            call(&cam, "content.set_entry_terms", json!({"id": id, "version": v3, "term_ids": []}))
                .await;
        assert!(error);
        assert_eq!(problem["code"], "permission_denied");
        let (error, problem) = call(
            &cam,
            "content.set_entry_authors",
            json!({"id": id, "version": v3, "author_ids": []}),
        )
        .await;
        assert!(error);
        assert_eq!(problem["code"], "permission_denied");
        // Bị từ chối thì không đổi gì: cùng phiên bản, danh sách còn.
        assert_eq!(read_entry(&app, &id).await.1["data"]["version"], v3.as_str());
        let terms = app
            .get(&format!("/api/v1/content/entries/{id}/terms"))
            .token("bob")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(terms["data"]["terms"].as_array().unwrap().len(), 1);
        let (error, set) =
            call(&ada, "content.set_entry_terms", json!({"id": id, "version": v3, "term_ids": []}))
                .await;
        assert!(!error, "{set}");
        let v4 = set["data"]["version"].as_str().unwrap().to_owned();
        let (error, set) = call(
            &ada,
            "content.set_entry_authors",
            json!({"id": id, "version": v4, "author_ids": []}),
        )
        .await;
        assert!(!error, "{set}");
        assert_eq!(set["data"]["authors"], json!([]));

        // Sửa bản nháp của bài đang đăng vẫn chỉ cần `content.write`.
        let (error, edited) = call(
            &cam,
            "content.update_entry",
            json!({"id": id, "version": "*", "excerpt": "Tóm tắt."}),
        )
        .await;
        assert!(!error, "{edited}");
        assert_eq!(edited["data"]["has_unpublished_changes"], true);
        for client in [cam, ada] {
            client.cancel().await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Tool đọc tác giả: cùng dữ liệu với REST; id lạ: `content.author_not_found`.
#[tokio::test]
async fn tool_doc_tac_gia() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let first = new_author(&app, "ada", "Nguyễn Văn An").await;
        let second = new_author(&app, "ada", "Trần Thị Bình").await;
        let bob = app.mcp("bob").await.unwrap();
        let (error, listed) = call(&bob, "content.list_authors", json!({"limit": 1})).await;
        assert!(!error, "{listed}");
        assert_eq!(listed["data"][0]["id"], second.as_str(), "mới trước");
        let cursor = listed["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let (_, next) =
            call(&bob, "content.list_authors", json!({"limit": 1, "cursor": cursor})).await;
        assert_eq!(next["data"][0]["id"], first.as_str());
        let (error, one) = call(&bob, "content.get_author", json!({"id": first})).await;
        assert!(!error, "{one}");
        let rest = app
            .get(&format!("/api/v1/content/authors/{first}"))
            .token("bob")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(one["data"], rest["data"]);
        let (error, missing) =
            call(&bob, "content.get_author", json!({"id": Uuid::now_v7()})).await;
        assert!(error);
        assert_eq!(missing["code"], "content.author_not_found");
        bob.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Khách này không sửa, đăng, xoá, đặt chuyên mục / tác giả, đọc tác giả của khách kia qua tool.
#[tokio::test]
async fn tool_ghi_cach_ly_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant("own")
            .user_in("shared", "token-shared", ADA, &PUBLISHER)
            .user_in("own", "token-own", ADA, &PUBLISHER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, created) =
            create(&app, "token-shared", json!({"kind": "post", "locale": "vi", "title": "Riêng"}))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let version = created["data"]["version"].as_str().unwrap().to_owned();
        let author = new_author(&app, "token-shared", "Riêng").await;
        let other = app.mcp("token-own").await.unwrap();
        // Khách kia có tác giả của mình (cùng tên) để đặt vào bài.
        let own_author = new_author(&app, "token-own", "Riêng").await;

        let calls = [
            ("content.get_entry", json!({"id": id})),
            ("content.get_entry_terms", json!({"id": id})),
            ("content.get_entry_authors", json!({"id": id})),
            ("content.update_entry", json!({"id": id, "version": "*", "title": "Lấn"})),
            ("content.publish", json!({"id": id, "version": "*"})),
            ("content.archive", json!({"id": id, "version": "*"})),
            ("content.delete_entry", json!({"id": id, "version": "*"})),
            ("content.set_entry_terms", json!({"id": id, "version": "*", "term_ids": []})),
            (
                "content.set_entry_authors",
                json!({"id": id, "version": "*", "author_ids": [own_author]}),
            ),
        ];
        for (name, args) in calls {
            let (error, problem) = call(&other, name, args).await;
            assert!(error, "{name}: {problem}");
            assert_eq!(problem["code"], "content.entry_not_found", "{name}");
        }
        let (error, problem) = call(&other, "content.get_author", json!({"id": author})).await;
        assert!(error);
        assert_eq!(problem["code"], "content.author_not_found");
        let (_, listed) = call(&other, "content.list_authors", json!({})).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1, "chỉ tác giả của mình");
        assert_eq!(listed["data"][0]["id"], own_author.as_str());

        // Bài của khách kia còn nguyên.
        let still = app
            .get(&format!("/api/v1/content/entries/{id}"))
            .token("token-shared")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(still["data"]["version"], version.as_str());
        assert_eq!(still["data"]["status"], "draft");
        other.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
