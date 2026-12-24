//! Test tool MCP trang cha con (C17b): `create_draft` có `parent_id` và `move_entry` đi qua cùng service, permission,
//! mã lỗi với REST — thiếu quyền, `version` cũ, cấp tối đa, cha không phải trang, chuyển trang đã đăng ghi chuyển
//! hướng tự động, cách ly khách. Chạy trên cả SQLite và PostgreSQL.

use std::collections::BTreeMap;

use autoxide_kernel::db::Queries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

use crate::redirects::{Redirect, SITE};
use crate::tests::create;

const PUBLISHER: [&str; 5] =
    ["content.read", "content.write", "content.delete", "content.publish", "content.manage"];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;

/// `ada` có mọi quyền; `cam` đọc và viết (không đăng); `bob` chỉ đọc.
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

/// Gọi tool: (có lỗi không, thân có cấu trúc). Thiếu quyền thì core trả lỗi giao thức: coi là lỗi, thân rỗng.
async fn call(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    match client.call_tool(tool(name, args)).await {
        Ok(answer) => {
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        }
        Err(_) => (true, Value::Null),
    }
}

/// Tạo mục qua REST (ada), trả `(id, version)`.
async fn make(app: &TestApp, token: &str, kind: &str, slug: &str) -> (String, String) {
    let body = json!({"kind": kind, "locale": "vi", "title": slug, "slug": slug});
    let (status, created) = create(app, token, body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    (
        created["data"]["id"].as_str().unwrap().to_owned(),
        created["data"]["version"].as_str().unwrap().to_owned(),
    )
}

async fn publish(app: &TestApp, id: &str) {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/publish"))
        .token("ada")
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
}

async fn get(app: &TestApp, token: &str, id: &str) -> Value {
    let answer =
        app.get(&format!("/api/v1/content/entries/{id}")).token(token).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK);
    answer.json()["data"].clone()
}

/// Chuyển hướng tự động của site: nguồn → (mã, đích).
async fn redirects(app: &TestApp) -> BTreeMap<String, (i32, Option<String>)> {
    let rows = app.default_tenant().db().read().find::<Redirect>().all().await.unwrap();
    rows.into_iter()
        .filter(|row| row.scope == SITE)
        .map(|row| (row.from_path, (row.status_code, row.to_url)))
        .collect()
}

#[tokio::test]
async fn tool_trang_con_thieu_quyen_bi_chan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (root, _) = make(&app, "ada", "page", "goc").await;
        let (page, version) = make(&app, "ada", "page", "trang").await;
        let (live, _) = make(&app, "ada", "page", "dang").await;
        publish(&app, &live).await;
        publish(&app, &root).await;
        let bob = app.mcp("bob").await.unwrap();
        let cam = app.mcp("cam").await.unwrap();

        let names = bob.list_all_tools().await.unwrap();
        assert!(!names.iter().any(|t| t.name == "content.move_entry"), "bob thấy move_entry");
        let names = cam.list_all_tools().await.unwrap();
        assert!(names.iter().any(|t| t.name == "content.move_entry"), "cam không thấy move_entry");

        let args = json!({"id": page, "version": "*", "parent_id": root});
        assert!(call(&bob, "content.move_entry", args).await.0);
        let child = json!({"kind": "page", "locale": "vi", "title": "Lậu", "parent_id": root});
        assert!(call(&bob, "content.create_draft", child).await.0);

        // Trang đang đăng: chuyển cần `content.publish`, cam không có.
        let args = json!({"id": live, "version": "*", "parent_id": root});
        let (error, problem) = call(&cam, "content.move_entry", args).await;
        assert!(error, "{problem}");
        let still = get(&app, "ada", &live).await;
        assert_eq!(still["parent_id"], Value::Null);
        assert_eq!(get(&app, "ada", &page).await["version"], version.as_str());
        bob.cancel().await.unwrap();
        cam.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_tao_trang_con_va_loi_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let (root, _) = make(&app, "ada", "page", "goc").await;
        let (post, _) = make(&app, "ada", "post", "bai").await;

        let args = json!({"kind": "page", "locale": "vi", "title": "Con", "slug": "con", "parent_id": root});
        let (error, made) = call(&ada, "content.create_draft", args).await;
        assert!(!error, "{made}");
        assert_eq!(made["data"]["parent_id"], root.as_str());
        assert_eq!(made["data"]["path"], "/goc/con");

        // Cha là bài viết, cha không tồn tại: lỗi đầu vào như REST.
        for parent in [post.as_str(), "00000000-0000-7000-8000-000000000001"] {
            let args = json!({"kind": "page", "locale": "vi", "title": "X", "parent_id": parent});
            let (error, problem) = call(&ada, "content.create_draft", args).await;
            assert!(error);
            assert_eq!(problem["code"], "validation_failed", "{problem}");
        }
        // Bài viết không có cha.
        let args = json!({"kind": "post", "locale": "vi", "title": "Y", "parent_id": root});
        let (error, problem) = call(&ada, "content.create_draft", args).await;
        assert!(error, "{problem}");

        // Tới cấp tối đa (5): cấp thứ 6 bị từ chối.
        let mut parent = root.clone();
        for level in 2..=5 {
            let args = json!({"kind": "page", "locale": "vi", "title": "T", "slug": format!("c{level}"), "parent_id": parent});
            let (error, made) = call(&ada, "content.create_draft", args).await;
            assert!(!error, "{made}");
            parent = made["data"]["id"].as_str().unwrap().to_owned();
        }
        let args = json!({"kind": "page", "locale": "vi", "title": "Sâu", "parent_id": parent});
        let (error, problem) = call(&ada, "content.create_draft", args).await;
        assert!(error);
        assert_eq!(problem["code"], "content.tree_too_deep", "{problem}");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_chuyen_trang_phien_ban_cu_chu_ky_va_chuyen_huong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let (q, _) = make(&app, "ada", "page", "q").await;
        let (p, p_version) = make(&app, "ada", "page", "p").await;
        let (c, _) = {
            let body =
                json!({"kind": "page", "locale": "vi", "title": "c", "slug": "c", "parent_id": p});
            let (status, created) = create(&app, "ada", body).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            (created["data"]["id"].as_str().unwrap().to_owned(), ())
        };
        for id in [&q, &p, &c] {
            publish(&app, id).await;
        }
        let p_version =
            get(&app, "ada", &p).await["version"].as_str().unwrap_or(&p_version).to_owned();

        // Phiên bản cũ: từ chối như 412, không đổi gì.
        let stale = "2000-01-01T00:00:00Z";
        let args = json!({"id": p, "version": stale, "parent_id": q});
        let (error, problem) = call(&ada, "content.move_entry", args).await;
        assert!(error);
        assert_eq!(problem["code"], "precondition_failed", "{problem}");
        assert!(redirects(&app).await.is_empty());
        // Thiếu `version`: lỗi đầu vào.
        let (error, _) = call(&ada, "content.move_entry", json!({"id": p, "parent_id": q})).await;
        assert!(error);

        // Chuyển trang đã đăng: đổi địa chỉ cả cây con và ghi 301 như REST.
        let args = json!({"id": p, "version": p_version, "parent_id": q});
        let (error, moved) = call(&ada, "content.move_entry", args).await;
        assert!(!error, "{moved}");
        assert_eq!(moved["data"]["path"], "/q/p");
        assert_eq!(get(&app, "ada", &c).await["path"], "/q/p/c");
        let found = redirects(&app).await;
        assert_eq!(found.get("/p"), Some(&(301, Some("/q/p".to_owned()))), "{found:?}");
        assert_eq!(found.get("/p/c"), Some(&(301, Some("/q/p/c".to_owned()))), "{found:?}");

        // Vòng: đặt `q` dưới con của nó thì từ chối; về gốc (bỏ `parent_id`) thì được.
        let args = json!({"id": q, "version": "*", "parent_id": c});
        let (error, problem) = call(&ada, "content.move_entry", args).await;
        assert!(error);
        assert_eq!(problem["code"], "content.tree_cycle", "{problem}");
        let (error, back) =
            call(&ada, "content.move_entry", json!({"id": p, "version": "*"})).await;
        assert!(!error, "{back}");
        assert_eq!(back["data"]["path"], "/p");
        // Bài viết không chuyển được.
        let (post, _) = make(&app, "ada", "post", "bai").await;
        let (error, _) =
            call(&ada, "content.move_entry", json!({"id": post, "version": "*"})).await;
        assert!(error);
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_trang_con_cach_ly_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &PUBLISHER)
            .user_in("own", "token-own", ADA, &PUBLISHER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (page, _) = make(&app, "token-shared", "page", "rieng").await;
        let (mine, _) = make(&app, "token-own", "page", "cua-toi").await;
        let other = app.mcp("token-own").await.unwrap();

        // Cha của khách khác: như không tồn tại.
        let args = json!({"kind": "page", "locale": "vi", "title": "Lấn", "parent_id": page});
        let (error, problem) = call(&other, "content.create_draft", args).await;
        assert!(error);
        assert_eq!(problem["code"], "validation_failed", "{problem}");
        // Chuyển trang của khách khác: không thấy.
        let args = json!({"id": page, "version": "*", "parent_id": mine});
        let (error, problem) = call(&other, "content.move_entry", args).await;
        assert!(error);
        assert_eq!(problem["code"], "content.entry_not_found", "{problem}");
        // Chuyển trang của mình xuống cha của khách khác: lỗi đầu vào.
        let args = json!({"id": mine, "version": "*", "parent_id": page});
        let (error, problem) = call(&other, "content.move_entry", args).await;
        assert!(error);
        assert_eq!(problem["code"], "validation_failed", "{problem}");
        other.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
