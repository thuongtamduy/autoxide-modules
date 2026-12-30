//! Luật của core áp cho bảng, khai trường, migration.

use autoxide_kernel::db::{Queries as _, TenantKey};

use super::*;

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
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        assert_eq!(app.undeclared_content("moderation"), Vec::<String>::new());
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

/// Bản mới bỏ nút khỏi dòng AI. Lùi về bản trước: nút trở lại từ mục của chính bản ghi đó, không có mục thì là nút gốc; kết luận của AI còn nguyên ở
/// cả hai chiều.
#[tokio::test]
async fn lui_ve_ban_truoc_thi_dong_ai_co_lai_nut() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let tenant = app.default_tenant();
        let (top, north) = (root(&app), Uuid::now_v7());
        let (with_item, alone) = (Uuid::now_v7(), Uuid::now_v7());
        let now = autoxide_kernel::time::Timestamp::now();
        let check = |record: Uuid| crate::entity::AiCheck {
            id: crate::ai::scan::row_id("shop.item", record),
            tenant_id: TenantKey::new(tenant.id()),
            kind: "shop.item".to_owned(),
            record_id: record,
            text_hash: "h".to_owned(),
            picture_hash: String::new(),
            verdicts: "[]".to_owned(),
            due_at: None,
            queued: String::new(),
            attempts: 0,
            failed: false,
            stamp: Uuid::now_v7(),
        };
        let item = crate::entity::Item {
            id: crate::ids::of("moderation_item", "shop.item", with_item),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: north,
            kind: "shop.item".to_owned(),
            record_id: with_item,
            status: crate::entity::status::OPEN.to_owned(),
            marks: "[]".to_owned(),
            opened_at: now,
            updated_at: now,
        };
        let write = tenant.db().begin_write().await.unwrap();
        write.insert(item).exec().await.unwrap();
        write.insert_many([check(with_item), check(alone)]).exec().await.unwrap();
        write.commit().await.unwrap();
        let read = async || {
            let read = tenant.db().read_latest();
            read.find::<crate::entity::AiCheck>().order_asc(crate::entity::AiCheck::ID).all().await
        };
        let before = read().await.unwrap();
        let mut units = before_m0003(&app).await;
        units.sort_unstable();
        let mut expected = vec![(with_item, north), (alone, top)];
        expected.sort_unstable();
        assert_eq!(units, expected);
        assert_eq!(read().await.unwrap(), before);
    })
    .await
    .unwrap();
}
