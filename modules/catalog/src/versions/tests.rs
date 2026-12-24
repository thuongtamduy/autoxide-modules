//! Test của bản đã đăng, trên cả SQLite và PostgreSQL.

mod edits;
mod keeping;
mod outside;

use autoxide_kernel::time::{Duration, Precision, Timestamp};
use autoxide_testkit::TestApp;
use serde_json::Value;

use crate::tests::{id, ok};

/// Số bản của `uri` (`/products/<id>` hay `/categories/<id>`), mới nhất trước.
async fn versions(app: &TestApp, uri: &str) -> Vec<Value> {
    ok(app, "GET", &format!("{uri}/versions"), None).await.as_array().unwrap().clone()
}

/// Trang của `uri` lúc `at` theo `ada`.
async fn shown_at(app: &TestApp, uri: &str, at: Timestamp) -> Value {
    ok(app, "GET", &format!("{uri}/shown-at?at={}", moment(at)), None).await
}

/// Giờ viết được trong địa chỉ.
fn moment(at: Timestamp) -> String {
    at.to_rfc3339_opts(Precision::Micros, true)
}

/// Đồng hồ tiến `minutes` phút; trả giờ mới.
fn later(app: &TestApp, minutes: i64) -> Timestamp {
    let now = app.clock().now() + Duration::from_mins(minutes);
    app.clock().set(now);
    now
}

fn page_of(product: &Value) -> String {
    format!("/products/{}", id(product))
}
