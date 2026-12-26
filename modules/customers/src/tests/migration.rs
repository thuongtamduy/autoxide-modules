//! Mọi migration lùi được, và nâng lại ra đúng schema cũ.

use super::*;

#[tokio::test]
async fn lui_roi_nang_lai() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        let schema = async || {
            let all = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
            format!("{all:?}")
        };
        let before = schema().await;
        kit::down_and_up(app.database()).await;
        assert_eq!(schema().await, before);
    })
    .await
    .unwrap();
}

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`).
#[cfg(test)]
mod kit {
    use autoxide_kernel::database::Database;
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;

    pub(super) async fn down_and_up(database: &Database) {
        let own = ModuleMigrations::new("customers", crate::migration::all());
        let migrator = Migrator::new(vec![own]).unwrap();
        let count = u32::try_from(crate::migration::all().len()).unwrap();
        migrator.down(database, "customers", count).await.unwrap();
        migrator.up(database).await.unwrap();
    }
}
