//! Trait `Content` cho module khác (`api.rs`): thứ nó đọc và địa chỉ nó trả. Chạy trên SQLite và PostgreSQL.

use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::api::{Content, SiteChoice, SiteScope};
use crate::org_tests::{ALL, entry, id, publish};
use serde_json::json;

/// Đọc bản đã đăng cho module khác (menu, bình luận: người vãng lai gọi được) không kéo thân bài, và trả địa chỉ đầy đủ
/// đúng như endpoint công khai.
#[tokio::test]
async fn doc_cho_module_khac_khong_keo_than_bai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ada", 1, &ALL).module(crate::module());
        let app = app.build().await.unwrap();
        let tenant = app.default_tenant();
        let content = app.api::<dyn Content>().unwrap();
        let id = id(&entry(&app, "ada", None, "post", "Bài", "bai").await);
        publish(&app, "ada", &id).await;
        let ids = [Uuid::parse_str(&id).unwrap()];
        let (seen, statements) = app.statements(content.published_entries(&tenant, &ids)).await;
        let seen = seen.unwrap();
        assert_eq!(seen[0].path, "/bai");
        let SiteScope::Tenant(addresses) = content.site(&tenant, SiteChoice::Tenant).await.unwrap()
        else {
            panic!("cả khách");
        };
        assert_eq!(addresses.entry(&seen[0]), "/bai-viet/bai");
        let read: Vec<&String> =
            statements.iter().filter(|sql| sql.contains("content_published")).collect();
        assert!(!read.is_empty() && read.iter().all(|sql| !sql.contains("body")), "{read:#?}");
    })
    .await
    .unwrap();
}

/// Module khác hỏi các website của khách: cái chung trước, website thiếu địa chỉ thì theo địa chỉ của khách.
#[tokio::test]
async fn cac_website_cua_khach() {
    TestDatabase::run(async |test| {
        let permissions = [&ALL[..], &["kernel.settings.manage"]].concat();
        let app = TestApp::builder(test).user("ada", 1, &permissions).module(crate::module());
        let app = app.build().await.unwrap();
        let tenant = app.default_tenant();
        let root = autoxide_kernel::tenancy::root_of(tenant.id());
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        autoxide_kernel::tenancy::OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        write.commit().await.unwrap();
        let root = root.as_uuid();
        let sites = json!({
            "a": {"org_id": root, "url": "https://a.example", "post_prefix": "/tin"},
            "b": {"org_id": root},
        });
        for (name, value) in
            [("content.site_url", "https://example.com"), ("content.sites", &sites.to_string())]
        {
            let uri = format!("/api/v1/kernel/settings/{name}");
            let put = app.put(&uri).token("ada").json(json!({"value": value})).send().await;
            assert!(put.unwrap().status_code().is_success(), "{name}");
        }
        let content = app.api::<dyn Content>().unwrap();
        let found = content.websites(&tenant).await.unwrap();
        let brief: Vec<_> = found
            .iter()
            .map(|one| (one.key.as_deref(), one.url.as_deref(), one.addresses.post_prefix.as_str()))
            .collect();
        assert_eq!(
            brief,
            [
                (None, Some("https://example.com"), "/bai-viet"),
                (Some("a"), Some("https://a.example"), "/tin"),
                (Some("b"), Some("https://example.com"), "/bai-viet"),
            ]
        );
        assert!(found.iter().all(|one| one.org_id == root));
        let SiteScope::Units(site) = content.site(&tenant, SiteChoice::Key("b")).await.unwrap()
        else {
            panic!("một website");
        };
        assert_eq!(
            (site.key.as_deref(), site.url.as_deref()),
            (Some("b"), Some("https://example.com"))
        );
    })
    .await
    .unwrap();
}
