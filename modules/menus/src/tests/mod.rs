//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL.
//! Chạy trên cả hai — `./check.sh` làm việc đó.
//!
//! `TestApp` dựng module như server (migration → `start` → route và tool → các lớp HTTP của core) cùng module
//! `content` (menu cần nó để kiểm bài viết), rồi gọi qua REST và MCP thật.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const EDITOR: [&str; 8] = [
    "menus.read",
    "menus.write",
    "menus.delete",
    "content.read",
    "content.write",
    "content.delete",
    "content.publish",
    "content.manage",
];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;

/// `ada` có mọi quyền (cả `content`, để tạo bài mà trỏ tới); `bob` chỉ đọc menu; `cam` đọc và viết nhưng không xoá.
async fn app(test: &TestDatabase) -> TestApp {
    // Cache menu công khai tắt: các test khác kiểm kết quả ngay sau khi đổi bên `content`; `cache.rs` bật riêng.
    TestApp::builder(test)
        .setting("APP_MENUS_PUBLIC_CACHE_SECONDS", "0")
        .user("ada", ADA, &EDITOR)
        .user("bob", BOB, &["menus.read"])
        .user("cam", CAM, &["menus.read", "menus.write"])
        .module(content::module())
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn create_menu(app: &TestApp, token: &str, body: Value) -> (StatusCode, Value) {
    let answer = app
        .post("/api/v1/menus")
        .token(token)
        .header("accept-language", "vi")
        .json(body)
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

/// Tạo menu `header` tiếng Việt, trả (id, phiên bản).
async fn header_menu(app: &TestApp) -> (String, String) {
    let (status, created) = create_menu(
        app,
        "ada",
        json!({"name": "Menu chính", "location": "header", "locale": "vi"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    (
        created["data"]["id"].as_str().unwrap().to_owned(),
        created["data"]["version"].as_str().unwrap().to_owned(),
    )
}

/// `If-Match` từ `version` của thân (số trần): thêm dấu ngoặc kép như `ETag`; `*` giữ nguyên.
fn etag(version: &str) -> String {
    if version == "*" { "*".to_owned() } else { format!("\"{version}\"") }
}

async fn add_item(app: &TestApp, menu: &str, version: &str, body: Value) -> TestResponse {
    app.post(&format!("/api/v1/menus/{menu}/items"))
        .token("ada")
        .header("accept-language", "vi")
        .header("if-match", &etag(version))
        .json(body)
        .send()
        .await
        .unwrap()
}

/// Thêm một mục `url`, trả (id mục, phiên bản mới của menu).
async fn add_url(
    app: &TestApp,
    menu: &str,
    version: &str,
    label: &str,
    parent: Option<&str>,
) -> (String, String) {
    let answer = add_item(
        app,
        menu,
        version,
        json!({"label": label, "url": "https://example.com/x", "parent_id": parent}),
    )
    .await;
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    let data = &answer.json()["data"];
    (data["id"].as_str().unwrap().to_owned(), data["menu_version"].as_str().unwrap().to_owned())
}

async fn read_menu(app: &TestApp, menu: &str) -> Value {
    let answer = app.get(&format!("/api/v1/menus/{menu}")).token("ada").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK);
    answer.json()["data"].clone()
}

/// Nhãn của cây mục dưới dạng chuỗi gọn: `a(b,c(d)),e`.
fn shape(items: &Value) -> String {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            let children = shape(&item["children"]);
            let label = item["label"].as_str().unwrap();
            if children.is_empty() { label.to_owned() } else { format!("{label}({children})") }
        })
        .collect::<Vec<_>>()
        .join(",")
}

async fn create_entry(app: &TestApp, title: &str) -> String {
    create_entry_in(app, title, "vi").await
}

async fn create_entry_in(app: &TestApp, title: &str, locale: &str) -> String {
    let answer = app
        .post("/api/v1/content/entries")
        .token("ada")
        .json(json!({"kind": "page", "locale": locale, "title": title}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    answer.json()["data"]["id"].as_str().unwrap().to_owned()
}

fn problem_fields(problem: &Value) -> Vec<(String, String)> {
    problem["errors"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|e| (e["field"].as_str().unwrap().to_owned(), e["code"].as_str().unwrap().to_owned()))
        .collect()
}

async fn read_menu_as(app: &TestApp, token: &str, menu: &str) -> Value {
    let answer = app.get(&format!("/api/v1/menus/{menu}")).token(token).send().await.unwrap();
    answer.json()["data"].clone()
}

mod cache;
mod catalog;
mod catalog_cache;
mod domains;
pub(crate) mod features;
mod find;
mod items;
mod locales;
mod look;
mod menus;
mod org;
mod public;
mod relocation;
mod safety;
mod terms;
mod terms_live;
mod tools;

/// Bài đã đăng: menu công khai chỉ trỏ tới bài như vậy.
async fn create_published_entry(app: &TestApp, title: &str) -> String {
    publish_entry(app, create_entry(app, title).await).await
}

async fn publish_entry(app: &TestApp, id: String) -> String {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/publish"))
        .token("ada")
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    id
}
