//! Test của việc ẩn vì lý do pháp lý: mọi đường công khai, phạm vi, quyền, sổ và ảnh. Chạy trên SQLite và PostgreSQL.

mod depths;
mod digital;
mod events;
mod images;
mod ledger;
mod public;
mod read_only;
mod scope;

use autoxide_testkit::TestApp;
use serde_json::{Value, json};

use crate::tests::{ok_as, send};

/// Lệnh ẩn theo khiếu nại.
pub(crate) fn complaint() -> Value {
    json!({"source": "complaint", "reason": "intellectual_property", "basis": "Luật Sở hữu trí tuệ, Điều 129"})
}

/// `ada` ẩn `uri` (`/products/<id>` hay `/categories/<id>`); trả câu trả lời.
pub(crate) async fn restrict(app: &TestApp, uri: &str, body: Value) -> Value {
    ok_as(app, "ada", "POST", &format!("{uri}/restrictions"), Some(body)).await
}

/// `ada` gỡ lệnh `done` (câu trả lời của [`restrict`]).
pub(crate) async fn lift(app: &TestApp, done: &Value) -> Value {
    let id = done["restriction"]["id"].as_str().unwrap();
    let body = json!({"lift_reason": "Khiếu nại bị bác", "lift_basis": "Kết luận 12"});
    ok_as(app, "ada", "POST", &format!("/restrictions/{id}/lift"), Some(body)).await
}

/// (mã HTTP, mã lỗi) của `who`.
async fn code(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (u16, String) {
    let (status, answer) = send(app, who, method, uri, "*", body).await;
    (status.as_u16(), answer["code"].as_str().unwrap_or_default().to_owned())
}

/// `GET /public<uri>`: mã HTTP và nguyên văn câu trả lời.
async fn page(app: &TestApp, uri: &str) -> (u16, String) {
    let answer = app.get(&format!("/api/v1/catalog/public{uri}")).send().await.unwrap();
    (answer.status_code().as_u16(), answer.text().to_owned())
}
