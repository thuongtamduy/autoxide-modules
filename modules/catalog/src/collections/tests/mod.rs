//! Test của bộ sưu tập, trên cả SQLite và PostgreSQL. Đồng hồ của test đứng yên ở giờ test đặt.

mod manage;
mod pages;
mod rules;
mod scope;

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::OrgId;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tests::{ALL, Tree, id, ok, public_names};

/// Ngày `day`/01/2030, 08:00 UTC.
fn day(day: i8) -> Timestamp {
    Timestamp::from_utc(2030, 1, day, 8, 0, 0).unwrap()
}

/// Cây gốc → A → A1, gốc → B, mỗi nút một website cùng tên khoá (`a`, `a1`, `b`). `ada`: mọi quyền cả khách; `north`: mọi quyền ở A;
/// `south`: ở B. Đồng hồ đứng ở ngày 1.
async fn world(test: &TestDatabase) -> (TestApp, Tree) {
    test.clock().set(day(1));
    let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
    let all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
    let mut ada = ALL.to_vec();
    ada.push("kernel.settings.manage");
    let app = TestApp::builder(test)
        .user("ada", 0xada, &ada)
        .member("north", 1, tree.a, &all)
        .member("south", 2, tree.b, &all)
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tree = tree.plant(&app, None).await;
    let sites = json!({
        "a": {"org_id": tree.a.as_uuid()},
        "a1": {"org_id": tree.a1.as_uuid()},
        "b": {"org_id": tree.b.as_uuid()},
    });
    setting(&app, "content.sites", &sites.to_string()).await;
    (app, tree)
}

async fn setting(app: &TestApp, name: &str, value: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let put = app.put(&uri).token("ada").json(json!({"value": value})).send().await.unwrap();
    assert!(put.status_code().is_success(), "{}", put.text());
}

/// Bộ tên `name` (tiếng Việt) thêm các trường của `more`.
fn named(name: &str, more: Value) -> Value {
    let mut body = json!({"translations": [{"locale": "vi", "name": name}]});
    for (key, value) in more.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

/// `ada` tạo bộ; trả `data`.
async fn made(app: &TestApp, name: &str, more: Value) -> Value {
    ok(app, "POST", "/collections", Some(named(name, more))).await
}

fn uri(collection: &Value) -> String {
    format!("/collections/{}", id(collection))
}

/// Tên sản phẩm website `site` (trống: cả khách) hiện trong bộ ở `slug`, trang đầu.
async fn inside(app: &TestApp, slug: &str, site: &str) -> Vec<String> {
    let site = if site.is_empty() { String::new() } else { format!("&site={site}") };
    public_names(app, &format!("/collections/{slug}/products?locale=vi{site}")).await
}
