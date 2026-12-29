//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL.
//! Chạy trên cả hai — `./check.sh` làm việc đó.
//!
//! `TestApp` dựng module như server cùng module `content` (tra website) rồi gọi qua REST và MCP thật.

mod access;
mod advice;
mod ai_label;
mod ai_words;
mod api;
pub(crate) mod categories;
pub(crate) mod closing;
pub(crate) mod concurrency;
mod foreign_ids;
pub(crate) mod images;
mod law_gaps;
mod leaks;
mod migration;
pub(crate) mod moves;
mod one_price;
mod org;
mod products;
mod public;
mod public_matrix;
mod races;
mod relocation;
pub(crate) mod tools;
mod tools_manage;
mod trash;

use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

/// Mọi quyền của module.
pub(crate) const ALL: [&str; 12] = [
    "catalog.read",
    "catalog.write",
    "catalog.prices.write",
    "catalog.publish",
    "catalog.delete",
    "catalog.manage",
    "catalog.documents.read",
    "catalog.documents.write",
    "catalog.restrictions.manage",
    "catalog.restrictions.lift",
    "catalog.digital.read",
    "catalog.digital.write",
];
pub(crate) const ADA: u128 = 0xada;

/// `ada` có mọi quyền ở cả khách, kèm sửa cài đặt; `bob` chỉ đọc.
pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    let mut ada = ALL.to_vec();
    ada.push("kernel.settings.manage");
    TestApp::builder(test)
        .user("ada", ADA, &ada)
        .user("bob", 0xb0b, &["catalog.read"])
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Gọi `/api/v1/catalog<uri>` với `If-Match: <version>` (`*`: phiên bản nào cũng được).
pub(crate) async fn send(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    version: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let version = if version == "*" { "*".to_owned() } else { format!("\"{version}\"") };
    let method = Method::from_name(method).unwrap();
    let mut request = app
        .request(method, &format!("/api/v1/catalog{uri}"))
        .token(who)
        .header("accept-language", "vi")
        .header("if-match", &version);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

/// Lệnh của `ada` phải thành công; trả `data`.
pub(crate) async fn ok(app: &TestApp, method: &str, uri: &str, body: Option<Value>) -> Value {
    ok_as(app, "ada", method, uri, body).await
}

pub(crate) async fn ok_as(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> Value {
    let (status, answer) = send(app, who, method, uri, "*", body).await;
    assert!(status.is_success(), "{method} {uri}: {status} {answer}");
    answer["data"].clone()
}

/// Lệnh của `ada` phải hỏng với mã HTTP và mã lỗi này; trả cả thân lỗi.
pub(crate) async fn refused(
    app: &TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    expected: (u16, &str),
) -> Value {
    let (status, answer) = send(app, "ada", method, uri, "*", body).await;
    let code = answer["code"].as_str().unwrap_or_default();
    assert_eq!((status.as_u16(), code), expected, "{method} {uri}: {answer}");
    answer
}

pub(crate) fn id(value: &Value) -> String {
    value["id"].as_str().unwrap().to_owned()
}

/// `trường:mã` của mọi lỗi đầu vào.
pub(crate) fn problems(answer: &Value) -> Vec<String> {
    let errors = answer["errors"].as_array().unwrap().iter();
    errors
        .map(|e| format!("{}:{}", e["field"].as_str().unwrap(), e["code"].as_str().unwrap()))
        .collect()
}

/// Sản phẩm một biến thể có giá 100.000 đ, tên `name`, SKU `sku`.
pub(crate) fn simple(name: &str, sku: &str) -> Value {
    json!({
        "kind": "physical",
        "translations": [{"locale": "vi", "name": name}],
        "variants": [{"sku": sku, "price": {"amount_minor": 100_000}}],
    })
}

/// Chảo gang ba cỡ, tuỳ chọn `size`.
pub(crate) fn pan() -> Value {
    json!({
        "kind": "physical",
        "tax_category": "vat.standard",
        "translations": [
            {"locale": "vi", "name": "Chảo gang", "summary": "Đúc nguyên khối", "description": "Đoạn một.\n\nĐoạn hai.", "unit": "cái"},
            {"locale": "en", "name": "Cast iron pan"},
        ],
        "options": [{"code": "size", "names": {"vi": "Cỡ", "en": "Size"}, "values": [
            {"code": "28", "names": {"vi": "28 cm"}},
            {"code": "26", "names": {"vi": "26 cm"}},
            {"code": "24", "names": {"vi": "24 cm"}},
        ]}],
        "variants": [
            {"sku": "CG24", "options": {"size": "24"}, "price": {"amount_minor": 590_000}},
            {"sku": "CG26", "options": {"size": "26"}, "barcode": "4006381333931", "weight_grams": 3100, "price": {"amount_minor": 690_000}},
        ],
    })
}

/// Tạo sản phẩm rồi mở bán; trả `data`.
pub(crate) async fn on_sale(app: &TestApp, who: &str, body: Value) -> Value {
    let made = ok_as(app, who, "POST", "/products", Some(body)).await;
    ok_as(app, who, "POST", &format!("/products/{}/put-on-sale", id(&made)), None).await
}

/// `GET /public<uri>` không đăng nhập.
pub(crate) async fn public(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let answer = app.get(&format!("/api/v1/catalog/public{uri}")).send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// Tên các mục của một trang danh sách công khai.
pub(crate) async fn public_names(app: &TestApp, uri: &str) -> Vec<String> {
    let (status, body) = public(app, uri).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    let data = body["data"].as_array().unwrap().iter();
    data.map(|one| one["name"].as_str().unwrap().to_owned()).collect()
}

/// Cây tổ chức: gốc → A → A1; gốc → B.
pub(crate) struct Tree {
    pub root: OrgId,
    pub a: OrgId,
    pub b: OrgId,
    pub a1: OrgId,
}

impl Tree {
    /// `who` khai website `a`, `a1`, `b` cho ba nút cùng tên.
    pub(crate) async fn websites(&self, app: &TestApp, who: &str) {
        let sites = json!({
            "a": {"org_id": self.a.as_uuid()},
            "a1": {"org_id": self.a1.as_uuid()},
            "b": {"org_id": self.b.as_uuid()},
        });
        let setting = app.put("/api/v1/kernel/settings/content.sites").token(who);
        let answer = setting.json(json!({"value": sites.to_string()})).send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
    }

    /// ID các nút, để cấp quyền trước khi dựng app.
    pub(crate) fn planned(root: OrgId) -> Tree {
        let unit = || OrgId::from_uuid(Uuid::now_v7());
        Tree { root, a: unit(), b: unit(), a1: unit() }
    }

    /// Ghi cây vào khách `slug` của `app`.
    pub(crate) async fn plant(mut self, app: &TestApp, slug: Option<&str>) -> Tree {
        let tenant = match slug {
            Some(slug) => app.tenant(slug).await.unwrap(),
            None => app.default_tenant(),
        };
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        self.root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), self.a, self.root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), self.b, self.root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), self.a1, self.a, 8).await.unwrap();
        write.commit().await.unwrap();
        self
    }
}
