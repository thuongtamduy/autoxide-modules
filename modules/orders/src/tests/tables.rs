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
        Migrator::new(vec![ModuleMigrations::new("orders", crate::migration::all())]).unwrap()
    }

    /// Lùi một bước; `false`: không còn gì để lùi.
    pub(super) async fn down(app: &TestApp) -> bool {
        !migrator().down(app.database(), "orders", 1).await.unwrap().is_empty()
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
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lui_ve_trong_roi_nang_lai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.guest_buys(&[(&pan, 1)], json!({})).await;
        let schema = async || {
            let own = |name: &str| name.starts_with("orders_") && name != "orders_migrations";
            autoxide_testkit::schema_snapshot_where(store.database(), own).await.unwrap()
        };
        let full = schema().await;
        assert!(full.tables.len() >= 13, "{full:?}");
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
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.guest_buys(&[(&pan, 1)], json!({})).await;
        let tenant = store.default_tenant();
        for (column, value) in [
            (Order::TOTAL_MINOR, 1),
            (Order::TAX_MINOR, 1),
            (Order::NET_MINOR, -1),
            (Order::PAID_MINOR, -1),
            // Hoàn khi chưa nhận đồng nào.
            (Order::REFUNDED_MINOR, 1),
            (Order::RETURNED_MINOR, 138_001),
            // Tổng vượt số người mua đã đồng ý.
            (Order::AGREED_MINOR, 137_999),
        ] {
            let write = tenant.db().begin_write().await.unwrap();
            assert!(write.update::<Order>().set(column, value).exec().await.is_err());
        }
        let write = tenant.db().begin_write().await.unwrap();
        assert!(write.update::<Part>().set(Part::RETURNED_QUANTITY, 2).exec().await.is_err());
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Lùi bước thêm điểm trên database đã có đơn trả bằng điểm: tiền của đơn còn nguyên, khoản đó thành khoản giảm tay.
#[tokio::test]
async fn lui_buoc_diem_giu_tien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let uri = format!("/orders/{}/lower-price", id(&order));
        let less = json!({"discount": {"amount_minor": 8_000, "label": "Khách quen"}});
        ok(&store, "boss", "POST", &uri, Some(less)).await;
        let tenant = store.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let update = write.update::<OrderDiscount>();
        let update = update.set(OrderDiscount::SOURCE, "points".to_owned());
        let update = update.set(OrderDiscount::POINTS, Some(80));
        update.set(OrderDiscount::LINES, Some("[[0,8000]]".to_owned())).exec().await.unwrap();
        write.commit().await.unwrap();
        assert!(down(&store).await);
        up(&store).await;
        let kept: Vec<OrderDiscount> = tenant.db().read_latest().find().all().await.unwrap();
        let kept: Vec<_> =
            kept.iter().map(|one| (one.source.as_str(), one.amount_minor, one.points)).collect();
        assert_eq!(kept, [("manual", 8_000, None)]);
        audit(&store).await;
    })
    .await
    .unwrap();
}
