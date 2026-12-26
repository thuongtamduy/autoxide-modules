//! Bảng đúng luật, đường lùi của migration trên database có dữ liệu, và chốt cuối ở database.

use self::kit::{down, up};
use super::*;
use crate::entity::{Cash, Parcel, Rate};

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestApp;

    fn migrator() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new("shipping", crate::migration::all())]).unwrap()
    }

    /// Lùi một bước; `false`: không còn gì để lùi.
    pub(super) async fn down(app: &TestApp) -> bool {
        !migrator().down(app.database(), "shipping", 1).await.unwrap().is_empty()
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
        let ownership =
            autoxide_testkit::schema_ownership_violations(&connection, &app.module_names())
                .await
                .unwrap();
        assert_eq!(ownership, Vec::<String>::new());
        let snapshot = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        let tenancy =
            autoxide_testkit::schema_tenancy_violations(&snapshot, &app.control_plane_tables());
        assert_eq!(tenancy, Vec::<String>::new());
        assert_eq!(
            autoxide_testkit::relocation_violations(&app).await.unwrap(),
            Vec::<String>::new()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lui_ve_trong_roi_nang_lai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.packed(&store.fake, &pan).await;
        let schema = async || {
            let own = |name: &str| name.starts_with("shipping_") && name != "shipping_migrations";
            autoxide_testkit::schema_snapshot_where(store.database(), own).await.unwrap()
        };
        let full = schema().await;
        assert!(full.tables.len() >= 12, "{full:?}");
        while down(&store).await {}
        assert!(schema().await.tables.is_empty());
        up(&store).await;
        assert_eq!(schema().await, full);
    })
    .await
    .unwrap();
}

/// Database từ chối những con số không bao giờ được có, kể cả khi code sai.
#[tokio::test]
async fn database_tu_choi_so_sai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.packed(&store.own, &pan).await;
        let tenant = store.default_tenant();
        macro_rules! refuses {
            ($record:ident, $column:ident, $value:expr) => {{
                let write = tenant.db().begin_write().await.unwrap();
                let update = write.update::<$record>().set($record::$column, $value);
                assert!(update.exec().await.is_err(), stringify!($column));
            }};
        }
        refuses!(Parcel, CASH_MINOR, -1);
        refuses!(Parcel, WEIGHT_GRAMS, -1);
        refuses!(Cash, COLLECTED_MINOR, Some(-1));
        refuses!(Rate, FEE_MINOR, -1);
        refuses!(Rate, STEP_GRAMS, Some(0));
    })
    .await
    .unwrap();
}
