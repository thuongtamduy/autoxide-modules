//! Bảng đúng luật, đường lùi của migration trên database có dữ liệu, dữ liệu về người làm.

use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::privacy::{PersonalData as _, USER_DELETED};

pub(super) use self::kit::{down, up};
use super::*;
use crate::people::People;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestApp;

    fn migrator() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new("inventory", crate::migration::all())]).unwrap()
    }

    /// Lùi một bước; `false`: không còn gì để lùi.
    pub(in crate::tests) async fn down(app: &TestApp) -> bool {
        !migrator().down(app.database(), "inventory", 1).await.unwrap().is_empty()
    }

    pub(in crate::tests) async fn up(app: &TestApp) {
        migrator().up(app.database()).await.unwrap();
    }
}

/// Lùi rồi nâng lại các migration sau `m0001_base`: database như bản đầu tiên để lại.
pub(super) async fn redo_since_base(app: &TestApp) {
    for _ in 1..crate::migration::all().len() {
        assert!(down(app).await);
    }
    up(app).await;
}

/// Một chút dữ liệu ở mọi bảng, do `ada` làm.
async fn fill(app: &TestApp) -> (String, String) {
    let (house, to) =
        (warehouse(app, "K1", json!({})).await, warehouse(app, "K2", json!({})).await);
    let milk = milk(app, "SUA").await;
    post(app, lot_receipt(&house, &milk, 10, "L1", "2099-01-01")).await;
    let held = json!({"key": "h", "org_id": root(app).as_uuid(), "lines": [{"variant_id": milk, "quantity": 1}]});
    ok(app, "ada", "POST", "/holds", Some(held)).await;
    let sending = json!({"from_warehouse_id": house, "to_warehouse_id": to, "lines": [{"variant_id": milk, "quantity": 1}]});
    ok(app, "ada", "POST", "/transfers", Some(sending)).await;
    let count = id(&ok(app, "ada", "POST", "/counts", Some(json!({"warehouse_id": house}))).await);
    let lines = json!({"lines": [{"variant_id": milk, "counted": 9, "lot": {"code": "L1"}}]});
    ok(app, "ada", "PUT", &format!("/counts/{count}/lines"), Some(lines)).await;
    ok(app, "ada", "POST", &format!("/counts/{count}/post"), Some(json!({}))).await;
    let supplier = json!({"code": "NCC", "name": "Công ty", "org_id": root(app).as_uuid()});
    let supplier = id(&ok(app, "ada", "POST", "/suppliers", Some(supplier)).await);
    let order = json!({"key": "po", "warehouse_id": house, "supplier_id": supplier, "lines": [{"variant_id": milk, "quantity": 2, "unit_cost_minor": 9}]});
    ok(app, "ada", "POST", "/purchases", Some(order)).await;
    let pieces = json!({"warehouse_id": house, "variant_id": milk, "lot": {"code": "L1"}, "serials": ["SN-1"]});
    ok(app, "ada", "POST", "/serials", Some(pieces)).await;
    (house, milk)
}

#[tokio::test]
async fn bang_dung_luat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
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
        let app = app(test).await;
        fill(&app).await;
        let schema = async || {
            let own = |name: &str| name.starts_with("inventory_") && name != "inventory_migrations";
            autoxide_testkit::schema_snapshot_where(app.database(), own).await.unwrap()
        };
        let full = schema().await;
        assert!(full.tables.len() >= 19, "{full:?}");
        while down(&app).await {}
        assert!(schema().await.tables.is_empty());
        up(&app).await;
        assert_eq!(schema().await, full);
        fill_again(&app).await;
    })
    .await
    .unwrap();
}

/// Nâng lại rồi thì dùng được ngay.
async fn fill_again(app: &TestApp) {
    let (house, pan) = (warehouse(app, "K1", json!({})).await, goods(app, "CHAO").await);
    post(app, receipt(&house, &pan, 1)).await;
    audit(app).await;
}

/// Database từ chối số âm, kể cả khi code sai: chốt cuối.
#[tokio::test]
async fn database_tu_choi_so_am() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        fill(&app).await;
        let tenant = app.default_tenant();
        for lot in [false, true] {
            let write = tenant.db().begin_write().await.unwrap();
            let result = if lot {
                write.update::<Lot>().set(Lot::ON_HAND, -1).exec().await
            } else {
                write.update::<Stock>().set(Stock::RESERVED, -1).exec().await
            };
            assert!(result.is_err());
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá: bỏ tên khỏi mọi dòng, con số của sổ không đổi; giao hai lần cũng vậy.
#[tokio::test]
async fn nguoi_lam_xuat_va_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, milk) = fill(&app).await;
        let tenant = app.default_tenant();
        let ada = Uuid::from_u128(ADA);
        let data = People.export(&tenant, ada).await.unwrap();
        for (part, rows) in [
            ("movements", 1),
            ("transfers", 1),
            ("stock_counts", 1),
            ("holds", 1),
            ("purchases", 1),
        ] {
            assert_eq!(data[part].as_array().unwrap().len(), rows, "{part}: {data}");
        }
        assert!(app.personal_data_modules().unwrap().contains(&"inventory"));
        let before = numbers(&app, &house, &milk).await;
        let deleted =
            Delivered::new(tenant.clone(), "auth", USER_DELETED, json!({"before": {"id": ada}}));
        for _ in 0..2 {
            People.handle(&deleted).await.unwrap();
        }
        let after = People.export(&tenant, ada).await.unwrap();
        assert!(after.as_object().unwrap().values().all(|part| part == &json!([])), "{after}");
        let named = tenant
            .db()
            .read_latest()
            .find::<Entry>()
            .filter(Entry::CREATED_BY.is_not_null())
            .count()
            .await
            .unwrap();
        assert_eq!((named, numbers(&app, &house, &milk).await), (0, before));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Từng cột giữ ID người đều được nêu cho lượt quét mỗi đêm của `privacy`, và thôi nêu khi đã bỏ dấu.
#[tokio::test]
async fn neu_moi_nguoi_con_dau() {
    use crate::entity::{Count, Movement, Purchase, Reservation, Transfer};
    TestDatabase::run(async |test| {
        let app = app(test).await;
        fill(&app).await;
        let tenant = app.default_tenant();
        assert_eq!(
            modules_common::people_check::listed(&People, &tenant).await.unwrap(),
            [Uuid::from_u128(ADA)]
        );
        modules_common::person_marks!(People, tenant, [
            Reservation[ID] CREATED_BY,
            Transfer[ID] CREATED_BY,
            Transfer[ID] CLOSED_BY,
            Transfer[ID] SETTLED_BY,
            Purchase[ID] CREATED_BY,
            Purchase[ID] CLOSED_BY,
            Count[ID] CREATED_BY,
            Count[ID] CLOSED_BY,
            Movement[ID] CREATED_BY,
            Entry[ID] CREATED_BY,
        ]);
        audit(&app).await;
    })
    .await
    .unwrap();
}
