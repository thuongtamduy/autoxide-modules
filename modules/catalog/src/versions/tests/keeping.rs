//! Hạn giữ và dọn.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::module::Module as _;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::versions::entity::{DocumentHolder, Version};

/// Bản thôi công khai quá 1 năm chỉ còn dữ liệu nhãn, quá 5 năm mới mất hẳn cùng tên người đứng tên giấy tờ. Bản đang công khai không bao giờ
/// bị dọn, dù đăng đã lâu.
#[tokio::test]
async fn don_theo_han() {
    TestDatabase::run(async |test| {
        let world = crate::price_plans::tests::World::new(test).await;
        let app = &world.app;
        let made = world.product("Bản đầu").await;
        let uri = page_of(&made);
        let first = app.clock().now();
        // Bản đầu có ghi tên người đứng tên một giấy tờ; tên khác thì bản đang công khai còn dùng.
        let tenant = app.default_tenant();
        let (old, used) = (Uuid::now_v7(), Uuid::now_v7());
        let transaction = tenant.db().begin_write().await.unwrap();
        for id in [old, used] {
            let row = DocumentHolder {
                id,
                tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
                org_id: Uuid::nil(),
                document_id: Uuid::now_v7(),
                name: "Người Một".to_owned(),
                erased_at: None,
                erase_reason: None,
            };
            transaction.insert(row).exec().await.unwrap();
        }
        let label = |holders: &[Uuid]| {
            let documents: Vec<Value> = holders
                .iter()
                .map(|id| json!({"document_id": id, "kind": "k", "number": "1", "issuer": "i", "holder_id": id, "issued_on": null, "expires_on": null}))
                .collect();
            json!({"names": {"vi": "Bản đầu"}, "lines": [], "statements": [], "min_age": null, "max_per_order": null, "exemption": null,
                "documents": documents})
            .to_string()
        };
        let set = transaction.update::<Version>().set(Version::LABEL, label(&[old, used]));
        set.filter(Version::SHOWN_TO.is_null()).exec().await.unwrap();
        transaction.commit().await.unwrap();
        later(app, 5);
        ok(app, "PATCH", &uri, Some(json!({"translations": [{"locale": "vi", "name": "Bản hai"}]}))).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        let set = transaction.update::<Version>().set(Version::LABEL, label(&[used]));
        set.filter(Version::SHOWN_TO.is_null()).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let clean = async || {
            let kind = crate::versions::clean::CLEAN;
            let job = JobContext::for_database(app.database().clone(), kind, Value::Null, 1);
            let job = job.declared_by(&crate::module().manifest());
            crate::versions::clean::Clean.run(&job).await.unwrap();
        };
        let names = async || {
            let read = tenant.db().read_latest();
            let rows = read.find::<DocumentHolder>().all().await.unwrap();
            rows.into_iter().map(|row| row.id).collect::<Vec<_>>()
        };
        let day = 24 * 60;
        later(app, 364 * day);
        clean().await;
        assert_eq!(shown_at(app, &uri, first).await["shown"]["content"]["texts"]["vi"]["name"], "Bản đầu");
        later(app, 3 * day);
        clean().await;
        let page = shown_at(app, &uri, first).await;
        assert_eq!(page["shown"]["content"], Value::Null);
        assert_eq!(page["shown"]["label"]["names"]["vi"], "Bản đầu", "nhãn giữ 5 năm");
        let now = shown_at(app, &uri, app.clock().now()).await;
        assert_eq!(now["shown"]["content"]["texts"]["vi"]["name"], "Bản hai");
        later(app, 4 * 365 * day - 3 * day);
        clean().await;
        assert_eq!((versions(app, &uri).await.len(), names().await.len()), (2, 2));
        later(app, 10 * day);
        clean().await;
        assert_eq!((versions(app, &uri).await.len(), names().await), (1, vec![used]));
        assert_eq!(shown_at(app, &uri, first).await["shown"], Value::Null);
    })
    .await
    .unwrap();
}
