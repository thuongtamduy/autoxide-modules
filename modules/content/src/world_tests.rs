//! Cửa hàng mẫu nhiều nút cho test: cây tổ chức, website theo nút, và các lệnh dựng dữ liệu hay dùng.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{ALL, call, id, made, publish};
use crate::support_tests::deliver;

/// Người quản trị khách `acme`.
const BOSS: u128 = 0xb055;

/// Khách `acme`: gốc → Bắc; gốc → Nam.
pub(crate) struct World {
    pub(crate) app: TestApp,
    pub(crate) root: OrgId,
    pub(crate) north: OrgId,
    pub(crate) south: OrgId,
}

fn boss() -> Principal {
    let names = ALL.iter().chain(&["kernel.settings.manage"]).map(|name| (*name).to_owned());
    Principal::new(Uuid::from_u128(BOSS), names)
}

impl World {
    pub(crate) async fn new(test: &TestDatabase) -> World {
        let app = TestApp::builder(test)
            .tenant("acme")
            .principal_in("acme", "boss", boss())
            .publish_users()
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let acme = app.tenant("acme").await.unwrap();
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, acme.id()).await.unwrap();
        OrgTree::insert(&write, acme.id(), north, root, 8).await.unwrap();
        OrgTree::insert(&write, acme.id(), south, root, 8).await.unwrap();
        write.commit().await.unwrap();
        World { app, root, north, south }
    }

    /// Địa chỉ công khai `path` ở khách của `who`.
    pub(crate) async fn resolve(&self, who: &str, path: &str) -> (StatusCode, Value) {
        call(&self.app, "GET", &format!("/public/resolve?locale=vi&path={path}"), who, None).await
    }

    /// Bài `slug` ở nút `org`, gắn các chuyên mục `terms` và tác giả `authors`, đã đăng.
    pub(crate) async fn post(
        &self,
        who: &str,
        org: OrgId,
        slug: &str,
        terms: &[&str],
        authors: &[&str],
    ) -> String {
        let post = draft(&self.app, who, org.as_uuid(), "post", slug).await;
        let uri = format!("/entries/{post}");
        put(&self.app, who, &format!("{uri}/terms"), json!({"term_ids": terms})).await;
        put(&self.app, who, &format!("{uri}/authors"), json!({"author_ids": authors})).await;
        publish(&self.app, who, &post).await;
        post
    }

    pub(crate) async fn settle(&self) {
        deliver(&self.app).await;
        while self.app.run_jobs().await.unwrap() > 0 {}
        deliver(&self.app).await;
    }
}

pub(crate) async fn put(app: &TestApp, who: &str, uri: &str, body: Value) {
    let (status, answer) = call(app, "PUT", uri, who, Some(body)).await;
    assert!(status.is_success(), "{uri}: {status} {answer}");
}

pub(crate) async fn draft(app: &TestApp, who: &str, org: Uuid, kind: &str, slug: &str) -> String {
    let body = json!({"kind": kind, "locale": "vi", "title": format!("Bài {slug}"), "slug": slug, "org_id": org});
    id(&made(app, "/entries", who, body).await)
}

pub(crate) async fn term(
    app: &TestApp,
    who: &str,
    org: Uuid,
    kind: &str,
    slug: &str,
    parent: Option<&str>,
) -> String {
    let mut body = json!({"kind": kind, "org_id": org, "translations": [{"locale": "vi", "name": format!("Tên {slug}"), "slug": slug}]});
    if let Some(parent) = parent {
        body["parent_id"] = json!(parent);
    }
    id(&made(app, "/terms", who, body).await)
}
