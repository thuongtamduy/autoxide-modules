//! Hạn giữ, dọn, tách / gộp khách.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::module::Module as _;
use autoxide_kernel::tenancy::root_of;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::tests::{ALL, Tree, ok_as, on_sale, simple};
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

/// Bản cũ đi theo nhánh khi tách, về lại khi gộp.
#[tokio::test]
async fn tach_gop() {
    TestDatabase::run(async |test| {
        let boss = || Principal::new(Uuid::from_u128(crate::tests::ADA), ALL.map(str::to_owned));
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned(root_of(acme.id())).plant(&app, Some("acme")).await;
        let mut body = simple("Bản đầu", "A");
        body["org_id"] = json!(tree.a.as_uuid());
        let made = on_sale(&app, "ada", body).await;
        let uri = page_of(&made);
        ok(
            &app,
            "PATCH",
            &uri,
            Some(json!({"translations": [{"locale": "vi", "name": "Bản hai"}]})),
        )
        .await;
        let list = format!("{uri}/versions");
        let kept = ok(&app, "GET", &list, None).await;
        assert_eq!(kept.as_array().unwrap().len(), 2);
        // Danh mục dùng chung: tách rồi thì mỗi bên có bản của mình.
        let shelf = crate::tests::categories::category(&app, "Kệ", None).await;
        let shelf = format!("/categories/{shelf}");
        let put = Some(json!({"category_ids": [shelf.rsplit('/').next()]}));
        ok(&app, "PATCH", &uri, put).await;
        let kept = ok(&app, "GET", &list, None).await;
        let work = async || {
            let dispatcher = app.modules().dispatcher().unwrap();
            while dispatcher.run_once().await.unwrap() > 0 {}
            while app.run_jobs().await.unwrap() > 0 {}
        };
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        work().await;
        assert_eq!(
            ok_as(&app, "north", "GET", &list, None).await,
            kept,
            "không thêm bản khi không gì đổi"
        );
        for (who, name) in [("ada", "Kệ gốc"), ("north", "Kệ nhánh")] {
            let change = json!({"translations": [{"locale": "vi", "name": name}]});
            ok_as(&app, who, "PATCH", &shelf, Some(change)).await;
        }
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        work().await;
        assert_eq!(ok(&app, "GET", &list, None).await, kept);
        // Gộp về: chỉ bản của khách nhận còn công khai, sửa tiếp được.
        let shown = async || {
            let rows = versions(&app, &shelf).await;
            let open: Vec<String> = rows.iter().filter(|row| row["shown_to"].is_null()).map(id).collect();
            assert_eq!(open.len(), 1, "{rows:?}");
            ok(&app, "GET", &format!("{shelf}/versions/{}", open[0]), None).await["content"]["texts"]["vi"]["name"].clone()
        };
        assert_eq!(shown().await, "Kệ gốc");
        let change = json!({"translations": [{"locale": "vi", "name": "Kệ sau gộp"}]});
        ok(&app, "PATCH", &shelf, Some(change)).await;
        assert_eq!(shown().await, "Kệ sau gộp");
    })
    .await
    .unwrap();
}
