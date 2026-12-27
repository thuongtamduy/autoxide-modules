//! Tách một nhánh thành khách riêng rồi gộp về, THẬT: kho của nhánh đi cùng tồn, lô, sổ, hàng đang giữ; số vẫn khớp sổ ở cả hai bên.

use autoxide_kernel::access::Principal;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::relocation_violations;

use super::*;
use crate::api::HoldStatus;

#[tokio::test]
async fn kho_di_theo_nhanh() {
    TestDatabase::run(async |test| {
        let boss =
            || Principal::new(Uuid::from_u128(ADA), everything().into_iter().map(str::to_owned));
        let app = TestApp::builder(test)
            .setting("APP_CATALOG_LAW_PACK", "none")
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(content::module())
            .module(::catalog::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        let own = |org: OrgId, more: Value| {
            let mut body = json!({"org_id": org.as_uuid()});
            for (name, value) in more.as_object().cloned().unwrap() {
                body[name] = value;
            }
            body
        };
        let a =
            warehouse(&app, "A", own(tree.a, json!({"serves": "everyone", "priority": 1}))).await;
        let top = warehouse(&app, "GOC", own(tree.root, json!({"priority": 2}))).await;
        let pan = goods_at(&app, "CHAO", Some(tree.a), json!({})).await;
        let shared = goods_at(&app, "CHUNG", None, json!({})).await;
        post(&app, receipt(&a, &pan, 10)).await;
        post(&app, receipt(&a, &shared, 3)).await;
        post(&app, receipt(&top, &shared, 5)).await;
        let inventory = orders(&app);
        let until = Timestamp::now() + Duration::from_mins(30);
        // Đơn 1 chỉ lấy ở kho A; đơn 2 nằm ở cả hai kho.
        for (key, variant, quantity) in [("orders:1", &pan, 4), ("orders:2", &shared, 6)] {
            let lines = [of(variant, quantity)];
            let request = HoldRequest::new(named(key), tree.a, &lines).until(until);
            assert!(matches!(
                inventory.hold(&acme, Actor::system(), request).await.unwrap(),
                Held::Held(_)
            ));
        }
        audit_tenant(&acme).await;

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        deliver(&app).await;
        audit_tenant(&acme).await;
        audit_tenant(&north).await;
        let row = ok(&app, "north", "GET", &format!("/warehouses/{a}/stock/{pan}"), None).await;
        assert_eq!((&row["on_hand"], &row["reserved"]), (&json!(10), &json!(4)));
        refused(
            &app,
            "ada",
            "GET",
            &format!("/warehouses/{a}"),
            None,
            (404, "inventory.warehouse_not_found"),
        )
        .await;
        inventory.commit(&north, Actor::system(), named("orders:1")).await.unwrap();
        // Phần của đơn 2 ở mỗi bên tự nhả khi hết hạn, ở đúng khách của nó.
        app.clock().set(until + Duration::from_mins(5));
        drain(&app).await;
        for tenant in [&acme, &north] {
            let hold = inventory.find_hold(tenant, named("orders:2")).await.unwrap().unwrap();
            assert_eq!((hold.status, hold.lines.len()), (HoldStatus::Expired, 1));
            audit_tenant(tenant).await;
        }
        assert!(inventory.find_hold(&acme, named("orders:1")).await.unwrap().is_none());

        modules_common::people_check::parted(
            &crate::people::People,
            (&acme, &north),
            boss().user_id(),
        )
        .await
        .unwrap();

        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        audit_tenant(&acme).await;
        let row = ok(&app, "ada", "GET", &format!("/warehouses/{a}/stock/{pan}"), None).await;
        assert_eq!((&row["on_hand"], &row["reserved"]), (&json!(6), &json!(0)));
        modules_common::people_check::joined(&crate::people::People, &acme, boss().user_id())
            .await
            .unwrap();
    })
    .await
    .unwrap();
}
