//! Bảng đúng luật, đường lùi của migration trên database có dữ liệu, và chốt cuối ở database.

use self::kit::{down, up};
use super::*;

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
