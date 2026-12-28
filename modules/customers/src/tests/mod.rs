//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL.
//! Chạy trên cả hai — `./check.sh` làm việc đó. Mỗi phần một file.
//!
//! `TestApp` dựng module như server (migration → `start` → route và tool → các lớp HTTP của core) với danh mục hành chính và hộp thông báo giả, rồi gọi
//! qua REST và MCP thật.

mod addresses;
mod api;
mod concurrent;
mod customers;
mod duplicates;
mod files;
mod find;
mod groups;
mod isolation;
mod loyalty;
mod merge;
mod migration;
mod moderation;
mod notes;
mod own;
mod privacy;
mod relocation;
mod review;
mod tools;

use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_address::api::testing::FakeAdministrativeUnits;
use autoxide_kernel::db::{AcceptedBy, HasId, InTenant, Queries as _, Record};
use autoxide_notifications::api::Notifier;
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) const ALL: [&str; 12] = [
    "customers.read",
    "customers.write",
    "customers.export",
    "customers.merge",
    "customers.accounts.detach",
    "customers.delete",
    "customers.groups.manage",
    "customers.notes.read",
    "customers.notes.write",
    "customers.points.redeem",
    "customers.loyalty.adjust",
    "customers.loyalty.manage",
];

const API: &str = "/api/v1/customers";

/// App có module và thứ nó cần, chưa có người dùng nào.
pub(crate) fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    let notifier = Arc::new(FakeNotifier::default());
    TestApp::builder(test)
        .provide::<dyn AdministrativeUnits>(Arc::new(FakeAdministrativeUnits::sample()))
        .provide::<dyn Notifier>(notifier.clone())
        .provide::<FakeNotifier>(notifier)
        .module(crate::module())
}

/// App một khách thuê đang thu ngày sinh, giới tính: `boss` có mọi quyền; `lan`, `minh` là người mua, chỉ đăng nhập.
async fn shop(test: &TestDatabase) -> TestApp {
    shop_of(builder(test)).await
}

/// Như [`shop`], với thêm điều người viết test đặt trước ở `app`.
async fn shop_of(app: TestAppBuilder<'_>) -> TestApp {
    let app = app.user("boss", 1, &ALL).user("lan", 0x1a, &[]).user("minh", 0x2b, &[]);
    let app = app.user("owner", 99, &["kernel.settings.manage"]).build().await.unwrap();
    for field in ["birth_date", "gender"] {
        let uri = format!("/api/v1/kernel/settings/customers.collect_{field}");
        let body = json!({"value": "true"});
        let answer = app.put(&uri).token("owner").json(body).send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
    }
    app
}

async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    call_at(app, method, uri, who, body, None).await
}

async fn call_at(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
    version: Option<&str>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let uri = if uri.starts_with("/api") { uri.to_owned() } else { format!("{API}{uri}") };
    let mut request = app.request(method, &uri).token(who);
    if let Some(version) = version {
        request = request.header("if-match", &format!("\"{version}\""));
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    let body = if answer.text().is_empty() { Value::Null } else { answer.json() };
    (status, body)
}

/// Lệnh phải thành công; trả `data`.
async fn ok(app: &TestApp, method: &str, uri: &str, who: &str, body: Option<Value>) -> Value {
    let (status, answer) = call(app, method, uri, who, body).await;
    assert!(status.is_success(), "{method} {uri}: {status:?} {answer}");
    answer["data"].clone()
}

/// (mã HTTP, `code`, mã của từng trường sai).
async fn refused(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (u16, String, Vec<String>) {
    let (status, answer) = call(app, method, uri, who, body).await;
    assert!(!status.is_success(), "{method} {uri}: {answer}");
    let fields = answer["errors"].as_array().cloned().unwrap_or_default();
    let fields = fields
        .iter()
        .map(|one| format!("{}:{}", one["field"].as_str().unwrap(), one["code"].as_str().unwrap()));
    (status.as_u16(), answer["code"].as_str().unwrap().to_owned(), fields.collect())
}

/// Thêm một khách, trả ID.
async fn customer(app: &TestApp, who: &str, body: Value) -> String {
    text(&ok(app, "POST", "", who, Some(body)).await["id"])
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a text: {value}")).to_owned()
}

fn uuid(value: &str) -> Uuid {
    Uuid::parse_str(value).unwrap()
}

/// Tên của mọi dòng trong một danh sách, theo thứ tự trả về.
fn names(rows: &Value) -> Vec<String> {
    rows.as_array().unwrap().iter().map(|row| text(&row["name"])).collect()
}

/// Địa chỉ hợp lệ ở danh mục giả.
fn address(line: &str) -> Value {
    json!({"recipient_name": "Ada Example", "recipient_phone": "0912 000 111", "province_code": "01",
        "commune_code": "00004", "line": line})
}

/// Mọi dòng của một bảng ở khách thuê mặc định.
async fn rows<R: Record + HasId>(app: &TestApp) -> Vec<R>
where
    R::Scope: AcceptedBy<InTenant>,
{
    app.default_tenant().db().read_latest().find::<R>().all().await.unwrap()
}

/// Giao mọi event và chạy mọi job tới khi hết việc.
async fn settle(app: &TestApp) {
    loop {
        while app.deliver_events().await.unwrap() > 0 {}
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
}
