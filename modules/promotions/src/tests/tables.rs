//! Bảng đúng luật, đường lùi của migration trên database có dữ liệu, và chốt cuối ở database.

use autoxide_kernel::db::TenantKey;

use self::kit::{down, up};
use super::*;

/// Bảng cài đặt như bản trước ghi nó.
mod older {
    use super::*;

    #[derive(autoxide_kernel::db::Record, Clone, Debug)]
    #[record(table = "promotions_settings", scope = tenant)]
    pub(super) struct Settings {
        #[record(primary_key)]
        pub(super) id: Uuid,
        pub(super) tenant_id: TenantKey,
        pub(super) org_id: Uuid,
        pub(super) home_id: Uuid,
        pub(super) level: i32,
        pub(super) max_percent: Option<i32>,
        pub(super) max_codes: Option<i32>,
        pub(super) seller_name: Option<String>,
        pub(super) seller_address: Option<String>,
        pub(super) seller_phone: Option<String>,
        pub(super) area: Option<String>,
        pub(super) restricted_goods: String,
        pub(super) updated_at: Timestamp,
    }
}

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestApp;

    fn migrator() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new("promotions", crate::migration::all())]).unwrap()
    }

    /// Lùi một bước; `false`: không còn gì để lùi.
    pub(super) async fn down(app: &TestApp) -> bool {
        !migrator().down(app.database(), "promotions", 1).await.unwrap().is_empty()
    }

    pub(super) async fn up(app: &TestApp) {
        migrator().up(app.database()).await.unwrap();
    }
}

#[tokio::test]
async fn bang_dung_luat() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        let connection = test.connect().await.unwrap();
        let names = app.module_names();
        let ownership = autoxide_testkit::schema_ownership_violations(&connection, &names).await;
        assert_eq!(ownership.unwrap(), Vec::<String>::new());
        let snapshot = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        let tenancy =
            autoxide_testkit::schema_tenancy_violations(&snapshot, &app.control_plane_tables());
        assert_eq!(tenancy, Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lui_ve_trong_roi_nang_lai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("MOT", json!({}), json!({})).await;
        store.guest_buys(&[(&pan, 1)], typed(&["MOT"])).await;
        let schema = async || {
            let own =
                |name: &str| name.starts_with("promotions_") && name != "promotions_migrations";
            autoxide_testkit::schema_snapshot_where(store.database(), own).await.unwrap()
        };
        let full = schema().await;
        assert!(full.tables.len() >= 10, "{full:?}");
        while down(&store).await {}
        assert!(schema().await.tables.is_empty());
        up(&store).await;
        assert_eq!(schema().await, full);
    })
    .await
    .unwrap();
}

/// Nâng cấp từ bản mà một nút có thể mang nhiều dòng cài đặt: còn một dòng, giới hạn gần nhất thắng, lời khai hàng cấm cộng lại. Lùi thì bảng về đúng như trước.
#[tokio::test]
async fn nhieu_dong_cai_dat_gop_lam_mot() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let tenant = store.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let unit = tree.a.as_uuid();
        settle_in(&store, unit, json!({"max_codes": 3})).await;
        let schema = async || {
            let own = |name: &str| name == "promotions_settings";
            autoxide_testkit::schema_snapshot_where(store.database(), own).await.unwrap()
        };
        let after = schema().await;
        assert!(down(&store).await);
        let before = schema().await;
        assert_ne!(before, after);
        let said = |reason: &str| {
            json!([{"reason": reason, "kind": "variant", "id": Uuid::nil()}]).to_string()
        };
        // Hai bản chép của nút trên: gần (tầng 2) rồi xa (tầng 1).
        for (level, percent, name, goods) in
            [(1, 50, "Xa", said("lottery")), (2, 20, "Gần", said("tobacco"))]
        {
            let row = older::Settings {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: unit,
                home_id: Uuid::now_v7(),
                level,
                max_percent: Some(percent * 100),
                max_codes: Some(9),
                seller_name: Some(name.to_owned()),
                seller_address: None,
                seller_phone: None,
                area: None,
                restricted_goods: goods,
                updated_at: at(OPENING),
            };
            let write = tenant.db().begin_write().await.unwrap();
            write.insert(row).exec().await.unwrap();
            write.commit().await.unwrap();
        }
        up(&store).await;
        assert_eq!(schema().await, after);
        let read = tenant.db().read_latest();
        let rows = read.find::<crate::entity::Settings>();
        let rows = rows.filter(crate::entity::Settings::ORG_ID.eq(unit)).all().await.unwrap();
        assert_eq!(rows.len(), 1, "{rows:#?}");
        let own = (rows[0].max_percent, rows[0].max_codes, rows[0].seller_name.as_deref());
        assert_eq!(own, (Some(2_000), Some(3), Some("Cửa hàng Ví Dụ")));
        assert!(["lottery", "tobacco"].iter().all(|one| rows[0].restricted_goods.contains(one)));
        assert!(down(&store).await);
        assert_eq!(schema().await, before);
        let rows = read.find::<older::Settings>().all().await.unwrap();
        assert!(rows.iter().all(|row| row.home_id == row.org_id && row.level == 1), "{rows:#?}");
        up(&store).await;
    })
    .await
    .unwrap();
}

/// Database từ chối những con số không bao giờ được có, và lượt thứ hai của cùng một đơn, kể cả khi code sai.
#[tokio::test]
async fn database_tu_choi_so_sai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("MOT", json!({}), json!({})).await;
        store.guest_buys(&[(&pan, 1)], typed(&["MOT"])).await;
        let tenant = store.default_tenant();
        for column in [Program::USED_COUNT, Program::USED_MINOR, Program::MIN_AMOUNT_MINOR] {
            let write = tenant.db().begin_write().await.unwrap();
            assert!(write.update::<Program>().set(column, -1).exec().await.is_err());
        }
        let write = tenant.db().begin_write().await.unwrap();
        assert!(write.update::<Code>().set(Code::USED_COUNT, -1).exec().await.is_err());
        drop(write);
        let twice = tenant.db().read_latest().find::<Use>().one().await.unwrap().unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        assert!(write.insert(Use { id: Uuid::now_v7(), ..twice }).exec().await.is_err());
        drop(write);
        audit(&store).await;
    })
    .await
    .unwrap();
}
