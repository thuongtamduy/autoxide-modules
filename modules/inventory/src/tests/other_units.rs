//! Hàng nằm ở một kho mà sản phẩm của nó nay thuộc nút khác, hay ở lại khách khác: kho đó vẫn đưa ra, đếm và sửa sổ được, chỉ không nhập thêm.

use autoxide_kernel::access::Principal;

use super::rejoin::World;
use super::*;

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(ADA), everything().into_iter().map(str::to_owned))
}

async fn raw(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let (status, answer) = call(app, who, method, &format!("/inventory{uri}"), "*", body).await;
    (status.as_u16(), answer)
}

/// Những lệnh lấy ra, sửa, đếm mà kho `house` KHÔNG làm được với `variant`; và nhập thêm phải bị từ chối.
async fn dua_ra(app: &TestApp, who: &str, house: &str, variant: &str) -> Vec<String> {
    let mut stuck = Vec::new();
    let issue = json!({"warehouse_id": house, "kind": "issue", "reason": "internal_use", "lines": [{"variant_id": variant, "quantity": 1}]});
    let count = id(&ok(app, who, "POST", "/counts", Some(json!({"warehouse_id": house}))).await);
    for (method, uri, body) in [
        ("POST", "/movements".to_owned(), issue),
        (
            "POST",
            "/adjustments".to_owned(),
            json!({"warehouse_id": house, "reason": "damage", "lines": [{"variant_id": variant, "quantity": -1}]}),
        ),
        (
            "PUT",
            format!("/counts/{count}/lines"),
            json!({"lines": [{"variant_id": variant, "counted": 1}]}),
        ),
    ] {
        let (status, answer) = raw(app, who, method, &uri, Some(body)).await;
        if status >= 300 {
            stuck.push(format!("{method} {uri}: {status} {}", answer["code"]));
        }
    }
    let more = receipt(house, variant, 1);
    refused(app, who, "POST", "/movements", Some(more), (404, "inventory.variant_not_found")).await;
    stuck
}

/// Dời nút sang nhánh khác của cây: hàng (của nút trên cũ) đang nằm ở kho phải còn đưa ra được.
#[tokio::test]
async fn doi_nut_van_dua_hang_ra_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let own = goods_at(&app, "CUA-A", Some(tree.a), json!({})).await;
        let house = warehouse(&app, "A1", json!({"org_id": tree.a1.as_uuid()})).await;
        post(&app, priced(&house, &own, 9, 100)).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        let stuck = dua_ra(&app, "ada", &house, &own).await;
        assert!(stuck.is_empty(), "{stuck:#?}");
    })
    .await
    .unwrap();
}

/// Tách A1 (có hàng của A), rồi gộp về dưới B: ở khách riêng đưa ra được, gộp xong thì sao.
#[tokio::test]
async fn gop_duoi_nut_khac_van_dua_hang_ra_duoc() {
    TestDatabase::run(async |test| {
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
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        let own = goods_at(&app, "CUA-A", Some(tree.a), json!({})).await;
        let house = warehouse(&app, "A1", json!({"org_id": tree.a1.as_uuid()})).await;
        post(&app, priced(&house, &own, 9, 100)).await;
        let kid = app.split_tenant("acme", tree.a1, "acme-a1", "spare").await.unwrap();
        app.users().set("kid", boss().in_tenant(kid.id()));
        assert_eq!(dua_ra(&app, "kid", &house, &own).await, Vec::<String>::new());
        app.merge_tenant("acme-a1", "acme", tree.b).await.unwrap();
        drain(&app).await;
        let stuck = dua_ra(&app, "ada", &house, &own).await;
        assert!(stuck.is_empty(), "{stuck:#?}");
    })
    .await
    .unwrap();
}

/// Hàng của chi nhánh hoàn về kho tổng, nơi không bán nó.
#[tokio::test]
async fn hoan_ve_kho_tong_van_dua_hang_ra_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        let own = goods_at(&app, "CUA-A", Some(tree.a), json!({})).await;
        let house = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let top = warehouse(&app, "TONG", json!({})).await;
        post(&app, priced(&house, &own, 5, 100)).await;
        let line = json!([{"variant_id": own, "quantity": 3}]);
        let held = json!({"key": "h", "org_id": tree.a.as_uuid(), "lines": line});
        let held = id(&ok(&app, "ada", "POST", "/holds", Some(held)).await);
        ok(&app, "ada", "POST", &format!("/holds/{held}/commit"), None).await;
        ok(
            &app,
            "ada",
            "POST",
            &format!("/holds/{held}/returns"),
            Some(json!({"key": "r", "warehouse_id": top, "lines": line})),
        )
        .await;
        assert_eq!(numbers(&app, &top, &own).await.0, 3);
        let stuck = dua_ra(&app, "ada", &top, &own).await;
        assert!(stuck.is_empty(), "{stuck:#?}");
    })
    .await
    .unwrap();
}

/// Phiếu kiểm mở lúc tách: có dòng "tìm thấy" hàng của nút trên mà kho này chưa từng có sổ. Các dòng khác phải chốt được.
#[tokio::test]
async fn phieu_kiem_qua_luot_tach() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = goods_at(app, "LA", None, json!({})).await;
        let count = id(&ok(app, "ada", "POST", "/counts", Some(json!({"warehouse_id": world.branch}))).await);
        let lines = json!({"lines": [{"variant_id": world.pan, "counted": 4}, {"variant_id": other, "counted": 1}]});
        ok(app, "ada", "PUT", &format!("/counts/{count}/lines"), Some(lines)).await;
        let north = world.split().await;
        let (status, answer) = raw(app, "north", "POST", &format!("/counts/{count}/post"), Some(json!({}))).await;
        let zero = json!({"lines": [{"variant_id": other, "counted": 0}]});
        let (again, _) = raw(app, "north", "PUT", &format!("/counts/{count}/lines"), Some(zero)).await;
        // Đếm thấy hàng mà khách này không có: phiếu nói rõ, và bỏ dòng đó (đếm 0) là chốt được phần còn lại.
        assert_eq!((status, &answer["code"], again), (404, &json!("inventory.variant_not_found"), 200));
        ok(app, "north", "POST", &format!("/counts/{count}/post"), Some(json!({}))).await;
        audit_tenant(&north).await;
    })
    .await
    .unwrap();
}

/// Lô mới của hàng theo hạn vẫn phải có hạn khi `catalog` của khách mới không biết hàng.
#[tokio::test]
async fn lo_moi_van_phai_co_han() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let milk = milk(app, "SUA").await;
        post(app, lot_receipt(&world.branch, &milk, 2, "L1", "2099-01-01")).await;
        let fix = |lot: &str| Some(json!({"warehouse_id": world.branch, "reason": "found", "lines": [{"variant_id": milk, "quantity": 1, "lot": {"code": lot}}]}));
        let before = raw(app, "ada", "POST", "/adjustments", fix("L2")).await;
        assert_eq!(before.0, 422);
        world.split().await;
        let after = raw(app, "north", "POST", "/adjustments", fix("L2")).await;
        assert_eq!((after.0, problems(&after.1)), (422, vec!["lines.0.lot.expires_on:required".to_owned()]));
    })
    .await
    .unwrap();
}
