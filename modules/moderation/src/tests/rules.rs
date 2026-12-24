//! Luật của core áp cho bảng, khai trường, tách / gộp khách, migration.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::time::Duration;
use autoxide_testkit::relocation_violations;

use super::*;
use crate::api::testing::undeclared;

#[tokio::test]
async fn bang_theo_dung_luat() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let connection = test.connect().await.unwrap();
        let modules = app.module_names();
        let ownership = autoxide_testkit::schema_ownership_violations(&connection, &modules);
        assert_eq!(ownership.await.unwrap(), Vec::<String>::new());
        let snapshot = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        let control = app.control_plane_tables();
        let tenancy = autoxide_testkit::schema_tenancy_violations(&snapshot, &control);
        assert_eq!(tenancy, Vec::<String>::new());
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let document = serde_json::to_value(app.openapi()).unwrap();
        let found = undeclared(&document, "moderation", &[&crate::declared::Declared]);
        assert_eq!(found, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Lùi rồi nâng lại: schema như cũ, module chạy tiếp được.
#[tokio::test]
async fn lui_roi_nang_lai() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = shelf.put(&tenant, root(&app), "Pod");
        saved(&tenant, id).await;
        settle(&app).await;
        let before = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        redo(&app).await;
        let after = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        assert_eq!(before, after);
        assert_eq!(titles(&app, "ada", "").await, Vec::<String>::new());
        saved(&tenant, id).await;
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Pod"]);
    })
    .await
    .unwrap();
}

/// Tách một nhánh rồi gộp về: mục và quyết định "không sao" đi theo hàng, từ khoá hai bên cùng có.
#[tokio::test]
async fn tach_va_gop_khach() {
    TestDatabase::run(async |test| {
        let shelf = Arc::new(Shelf::default());
        let names = || ALL.iter().map(|name| (*name).to_owned());
        let boss = || Principal::new(Uuid::from_u128(0xada), names());
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "boss", boss())
            .module(Shop(shelf.clone()))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let north = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        let top = OrgTree::insert_root(&write, acme.id()).await.unwrap();
        OrgTree::insert(&write, acme.id(), north, top, 8).await.unwrap();
        write.commit().await.unwrap();

        ok(&app, "boss", "POST", "/keywords", Some(json!({"phrase": "chổi lúa"}))).await;
        ok(&app, "boss", "PUT", "/defaults/tobacco", Some(json!({"enabled": false}))).await;
        let stays = shelf.put(&acme, top.as_uuid(), "Pod ở lại");
        let goes = shelf.put(&acme, north.as_uuid(), "Chổi lúa đi");
        // Ở nút gốc, dùng chung: khi tách thì module gốc CHÉP nó sang khách mới với cùng ID, như danh mục của `catalog`.
        let shared = shelf.put(&acme, top.as_uuid(), "Vape dùng chung");
        for id in [stays, goes, shared] {
            saved(&acme, id).await;
        }
        settle(&app).await;
        let page = ok(&app, "boss", "GET", "/items", None).await;
        let of = |title: &str| {
            let rows = page["data"].as_array().unwrap();
            let row = rows.iter().find(|row| row["title"] == title).unwrap();
            text(row, "id").to_owned()
        };
        ok(&app, "boss", "POST", &format!("/items/{}/dismiss", of("Chổi lúa đi")), None).await;

        shelf.send(&acme, "acme-north", &[goes], &[shared]);
        let new = app.split_tenant("acme", north, "acme-north", "spare").await.unwrap();
        let new_root = root_of(new.id()).as_uuid();
        settle(&app).await;
        let rows = async |tenant: &autoxide_kernel::tenancy::TenantContext| {
            use autoxide_kernel::db::Queries as _;
            let read = tenant.db().read_latest();
            let items = read.find::<crate::entity::Item>().all().await.unwrap();
            let words = read.find::<crate::entity::KeywordRow>().count().await.unwrap();
            let off = read.find::<crate::entity::SwitchedOff>().count().await.unwrap();
            let mut items: Vec<(Uuid, String, Uuid)> =
                items.into_iter().map(|item| (item.record_id, item.status, item.org_id)).collect();
            items.sort();
            (items, words, off)
        };
        // Quyết định đi theo hàng sang khách mới, và lượt quét lại ở đó (dấu băm không theo khách) không mở nó ra lại.
        assert_eq!(
            rows(&new).await,
            (
                vec![
                    (goes, "dismissed".to_owned(), new_root),
                    (shared, "open".to_owned(), new_root)
                ],
                1,
                1
            )
        );
        let acme = app.tenant("acme").await.unwrap();
        assert_eq!(
            rows(&acme).await,
            (
                vec![
                    (stays, "open".to_owned(), top.as_uuid()),
                    (shared, "open".to_owned(), top.as_uuid())
                ],
                1,
                1
            )
        );

        // Trong lúc tách, khách cũ xoá rồi thêm lại đúng từ đó: gộp về vẫn là một từ, không phải xung đột.
        let words = ok(&app, "boss", "GET", "/keywords", None).await;
        let word = format!("/keywords/{}", text(&words["data"][0], "id"));
        assert_eq!(send(&app, "boss", "DELETE", &word, "*", None).await.0, StatusCode::NO_CONTENT);
        ok(&app, "boss", "POST", "/keywords", Some(json!({"phrase": "Chổi lúa"}))).await;
        app.clock().advance(Duration::from_mins(1));
        settle(&app).await;
        shelf.send(&new, "acme", &[goes], &[]);
        let acme = app.merge_tenant("acme-north", "acme", top).await.unwrap();
        settle(&app).await;
        let (items, words, off) = rows(&acme).await;
        assert_eq!((words, off), (1, 1));
        let mut statuses: Vec<(Uuid, String)> =
            items.into_iter().map(|(id, status, _)| (id, status)).collect();
        statuses.sort();
        let mut expected = vec![
            (stays, "open".to_owned()),
            (goes, "dismissed".to_owned()),
            (shared, "open".to_owned()),
        ];
        expected.sort();
        assert_eq!(statuses, expected);
    })
    .await
    .unwrap();
}
