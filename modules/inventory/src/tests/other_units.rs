//! Hàng nằm ở một kho mà sản phẩm của nó nay thuộc nút khác, hay ở lại khách khác: kho đó vẫn đưa ra, đếm và sửa sổ được, chỉ không nhập thêm.

use autoxide_kernel::access::{Principal, Scope};
use autoxide_testkit::MemoryStorage;

use self::kit::Storage;
use super::rejoin::World;
use super::*;

#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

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

fn grants() -> Vec<(&'static str, Scope)> {
    ALL.iter().chain(&["catalog.read"]).map(|name| (*name, Scope::Subtree)).collect()
}

async fn receive(app: &TestApp, who: &str, order: &str, lines: Value) -> (u16, Value) {
    let uri = format!("/inventory/purchases/{order}");
    let (status, seen) = call(app, who, "GET", &uri, "*", None).await;
    assert!(status.is_success(), "{seen}");
    let version = seen["data"]["version"].as_str().unwrap().to_owned();
    let (status, answer) =
        call(app, who, "POST", &format!("{uri}/receive"), &version, Some(json!({"lines": lines})))
            .await;
    (status.as_u16(), answer)
}

async fn import(app: &TestApp, who: &str, importer: &str, csv: &str) -> (i64, Value) {
    let uri = format!("/api/v1/kernel/imports?importer={importer}&dry_run=false");
    let made = app.post(&uri).token(who).bytes(csv.as_bytes().to_vec()).send().await.unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
    let own = format!("/kernel/imports/{}", id(&made.json()["data"]));
    drain(app).await;
    let (_, view) = call(app, who, "GET", &own, "*", None).await;
    let (_, errors) = call(app, who, "GET", &format!("{own}/errors?limit=100"), "*", None).await;
    (view["data"]["rows_written"].as_i64().unwrap_or(-1), errors["data"].clone())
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

/// Gốc đặt cho kho nhánh một đơn mua: một món đang bán, một món còn nháp. Thủ kho nhánh nhận món đang bán.
#[tokio::test]
async fn don_mua_co_mot_mon_nhap() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let app = builder(test).member("north", 0x1, tree.a, &grants()).build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let house = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let pan = goods(&app, "CHAO").await;
        let draft = json!({"kind": "physical", "translations": [{"locale": "vi", "name": "Nháp"}], "variants": [{"sku": "NHAP"}]});
        let (_, draft) = call(&app, "ada", "POST", "/catalog/products", "*", Some(draft)).await;
        let draft = id(&draft["data"]["variants"][0]);
        let order = json!({"warehouse_id": house, "lines": [{"variant_id": pan, "quantity": 3}, {"variant_id": draft, "quantity": 3}]});
        let order = ok(&app, "ada", "POST", "/purchases", Some(order)).await;
        let line = |at: usize| json!([{"line_id": order["lines"][at]["id"], "quantity": 3}]);
        let first = receive(&app, "north", &id(&order), line(0)).await;
        let second = receive(&app, "north", &id(&order), line(1)).await;
        assert_eq!(first.0, 200, "món đang bán: {} {}; món nháp: {} {}", first.0, first.1["detail"], second.0, second.1["detail"]);
    })
    .await
    .unwrap();
}

/// Đơn mua hai món, kho dời sang nhánh khác, một món không còn thấy được: món kia vẫn phải nhận được, vì bản tách khách thì nhận được.
#[tokio::test]
async fn don_mua_mot_mon_khuat_khong_chan_mon_kia() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let own = goods_at(&app, "CUA-A", Some(tree.a), json!({})).await;
        let shared = goods(&app, "CHUNG").await;
        let house = warehouse(&app, "A1", json!({"org_id": tree.a1.as_uuid()})).await;
        let order = json!({"warehouse_id": house, "lines": [{"variant_id": own, "quantity": 4}, {"variant_id": shared, "quantity": 4}]});
        let order = ok(&app, "ada", "POST", "/purchases", Some(order)).await;
        assert_eq!(receive(&app, "ada", &id(&order), json!([{"line_id": order["lines"][0]["id"], "quantity": 1}])).await.0, 200);
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        let got = receive(&app, "ada", &id(&order), json!([{"line_id": order["lines"][1]["id"], "quantity": 4}])).await;
        let edit = raw(&app, "ada", "PUT", &format!("/purchases/{}", id(&order)), Some(json!({"lines": [{"variant_id": own, "quantity": 1}, {"variant_id": shared, "quantity": 4}]}))).await;
        assert_eq!((got.0, edit.0), (200, 200), "{} {}", got.1["code"], edit.1["code"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hàng của nút trên có đặt ngưỡng; tách rồi xuất hết: danh sách cần nhập báo mãi một món không nhập được, tắt ngưỡng được không.
#[tokio::test]
async fn nguong_cua_hang_la_tat_duoc() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let uri = format!("/warehouses/{}/stock/{}/settings", world.branch, world.pan);
        ok(app, "ada", "PUT", &uri, Some(json!({"low_threshold": 5, "location": "A-01"}))).await;
        let north = world.split().await;
        orders(app).release(&north, Actor::system(), named(super::rejoin::BIG)).await.unwrap();
        ok(app, "north", "POST", "/movements", Some(json!({"warehouse_id": world.branch, "kind": "issue", "reason": "internal_use", "lines": [{"variant_id": world.pan, "quantity": 3}]}))).await;
        let reorder = listed(app, "north", "/reorder").await;
        let off = raw(app, "north", "PUT", &uri, Some(json!({}))).await;
        assert_eq!((reorder.len(), off.0), (1, 200), "{}", off.1["code"]);
        assert_eq!(listed(app, "north", "/reorder").await.len(), 0);
    })
    .await
    .unwrap();
}

/// Hàng của nhánh khác đang có sổ ở kho: file tồn đầu kỳ nhập thêm lô mới được không (REST thì 404).
#[tokio::test]
async fn ton_dau_ky_khong_nhap_them_hang_la() {
    TestDatabase::run(async |test| {
        let app = builder(test).publish_users().provide::<dyn Storage>(Arc::new(MemoryStorage::new())).build().await.unwrap();
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let facts = json!({"track_lots": true});
        let own = goods_at(&app, "CUA-A", Some(tree.a), facts).await;
        let house = warehouse(&app, "A1", json!({"org_id": tree.a1.as_uuid()})).await;
        post(&app, lot_receipt(&house, &own, 2, "L1", "2099-01-01")).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        refused(&app, "ada", "POST", "/movements", Some(lot_receipt(&house, &own, 5, "L2", "2099-01-01")), (404, "inventory.variant_not_found")).await;
        let csv = "warehouse,sku,lot,expires_on,quantity,unit_cost,currency\nA1,CUA-A,L2,2099-01-01,500,1000,VND\n";
        let (written, errors) = import(&app, "ada", "inventory.opening_stock", csv).await;
        assert_eq!(written, 0, "NHẬP THÊM ĐƯỢC: tồn {:?}, lỗi {errors}", numbers(&app, &house, &own).await);
    })
    .await
    .unwrap();
}

/// Hàng khuất chuyển được giữa hai kho cùng nút, không lên kho chưa có nó và không thấy được nó.
#[tokio::test]
async fn hang_khuat_chuyen_trong_nut() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let app = builder(test).member("store", 0x3, tree.a1, &grants()).build().await.unwrap();
        let tenant = app.default_tenant();
        let tree = tree.plant(&tenant).await;
        let own = goods_at(&app, "CUA-A", Some(tree.a), json!({})).await;
        let house = warehouse(&app, "A1", json!({"org_id": tree.a1.as_uuid()})).await;
        let second = warehouse(&app, "A1B", json!({"org_id": tree.a1.as_uuid()})).await;
        let top = warehouse(&app, "TONG", json!({})).await;
        for one in [&house, &second] { post(&app, receipt(one, &own, 9)).await; }
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        for (to, status) in [(&second, 201), (&top, 404)] {
            let body = json!({"from_warehouse_id": house, "to_warehouse_id": to, "lines": [{"variant_id": own, "quantity": 1}]});
            assert_eq!(raw(&app, "store", "POST", "/transfers", Some(body)).await.0, status);
        }
    })
    .await
    .unwrap();
}

/// Sau khi tách: hàng mà `catalog` ở đây không biết không sang kho của nút khác chưa từng có nó.
#[tokio::test]
async fn hang_la_khong_sang_nut_khac() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let low = warehouse(app, "THAP", json!({"org_id": world.tree.a1.as_uuid(), "serves": "everyone", "priority": 9})).await;
        let north = world.split().await;
        orders(app).release(&north, Actor::system(), named(super::rejoin::BIG)).await.unwrap();
        let body = json!({"from_warehouse_id": world.branch, "to_warehouse_id": low, "lines": [{"variant_id": world.pan, "quantity": 1}]});
        let (status, answer) = call(app, "north", "POST", "/inventory/transfers", "*", Some(body)).await;
        assert_eq!(status.as_u16(), 404, "{answer}");
    }).await.unwrap();
}
