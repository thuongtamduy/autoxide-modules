//! Event của lệnh ẩn nằm ở chủ đề nào: trang hoạt động của sản phẩm, danh mục (core đọc nhật ký theo chủ đề) mở cho ai xem được nó, nên ở đó
//! không được có người ra lệnh hay lý do. App của test không có module `audit`, nên kiểm ngay ở bảng event mà nhật ký chép từ đó.

use autoxide_kernel::db::Queries as _;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use super::*;
use crate::price_plans::tests::World;
use crate::tests::{id, ok};

/// Bảng event của core, phần test cần đọc.
#[derive(autoxide_kernel::db::Record, Clone, Debug)]
#[record(table = "catalog_events", scope = tenant)]
struct Told {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: autoxide_kernel::db::TenantKey,
    name: String,
    subject: Option<String>,
    actor_user_id: Option<Uuid>,
    actor_kind: Option<String>,
    payload: String,
}

/// Mọi event có chủ đề `subject`, cũ trước.
async fn about(app: &TestApp, subject: &str) -> Vec<Told> {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let find = read.find::<Told>().filter(Told::SUBJECT.eq(Some(subject.to_owned())));
    find.order_asc(Told::ID).all().await.unwrap()
}

/// Sản phẩm và danh mục, mỗi thứ một lệnh ở chính nút của nó và một lệnh chỉ ở chi nhánh A; gỡ cả hai, xoá chứng cứ một lệnh.
#[tokio::test]
async fn trang_hoat_dong_khong_ke_ai_ra_lenh() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let product = id(&world.product("Chung").await);
        let category = json!({"translations": [{"locale": "vi", "name": "Bếp"}]});
        let category = id(&ok(app, "POST", "/categories", Some(category)).await);
        for (kind, path, record, usual) in [
            ("product", "products", &product, "catalog.product_status_changed"),
            ("category", "categories", &category, "catalog.category_created"),
        ] {
            let uri = format!("/{path}/{record}");
            let mut branch = complaint();
            branch["org_id"] = json!(tree.a.as_uuid());
            let orders =
                [restrict(app, &uri, complaint()).await, restrict(app, &uri, branch).await];
            for order in &orders {
                lift(app, order).await;
            }
            let first = id(&orders[0]["restriction"]);
            let why = Some(json!({"erase_reason": "Chủ dữ liệu đòi xoá"}));
            ok(app, "POST", &format!("/restrictions/{first}/erase-evidence"), why).await;

            // Chủ đề của bản ghi: những dòng bình thường, và bốn lần đổi chỗ hiện, không người làm, không lệnh, không lý do.
            let rows = about(app, &format!("catalog.{kind}:{record}")).await;
            assert!(rows.iter().any(|row| row.name == usual), "{rows:#?}");
            let moved = format!("catalog.{kind}_visibility_changed");
            let (moves, others): (Vec<&Told>, Vec<&Told>) =
                rows.iter().partition(|row| row.name == moved);
            assert_eq!(moves.len(), 4, "{rows:#?}");
            let bare = json!({"org_id": tree.root.as_uuid(), format!("{kind}_id"): record});
            for row in moves {
                assert_eq!(serde_json::from_str::<Value>(&row.payload).unwrap(), bare);
                assert_eq!(row.actor_user_id, None, "{row:?}");
                assert_eq!(row.actor_kind.as_deref(), Some("system"), "{row:?}");
            }
            for row in others {
                assert!(!row.name.contains("restrict"), "{row:?}");
                assert!(!row.payload.contains("intellectual_property"), "{row:?}");
                for order in &orders {
                    assert!(!row.payload.contains(&id(&order["restriction"])), "{row:?}");
                }
            }

            // Chủ đề của lệnh: đủ từng bước, đúng người làm, và vẫn nêu ID thứ bị ẩn cho nơi nhận.
            let (hid, lifted) = (
                format!("catalog.{kind}_restricted"),
                format!("catalog.{kind}_restriction_lifted"),
            );
            let erased = "catalog.restriction_evidence_erased".to_owned();
            let steps = [vec![hid.clone(), lifted.clone(), erased], vec![hid, lifted]];
            for (order, steps) in orders.iter().zip(steps) {
                let rows =
                    about(app, &format!("catalog.restriction:{}", id(&order["restriction"]))).await;
                assert_eq!(rows.iter().map(|row| row.name.clone()).collect::<Vec<_>>(), steps);
                for row in &rows {
                    assert_eq!(row.actor_user_id, Some(Uuid::from_u128(0xada)), "{row:?}");
                    let payload: Value = serde_json::from_str(&row.payload).unwrap();
                    assert_eq!(payload["target_id"], json!(record), "{payload}");
                }
            }
        }
        // Loại của lệnh không khai với core: không ai mở được trang hoạt động của nó.
        let known = app.modules().resources().types();
        assert!(known.contains(&"catalog.product") && !known.contains(&"catalog.restriction"));
    })
    .await
    .unwrap();
}
