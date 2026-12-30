//! Hàng đang nằm trong kho mà sản phẩm (chưa từng mở bán, nên xoá được) đã bị xoá hẳn khỏi `catalog`: kho vẫn xuất, đếm, chuyển được cho tới hết, và không nhập thêm.

use super::*;

/// Kho `NHANH` ở nút A có 3 cái của một hàng, kho `MOI` cùng nút chưa có gì.
struct World {
    app: TestApp,
    tree: Tree,
    house: String,
    other: String,
}

impl World {
    async fn new(test: &TestDatabase) -> World {
        let app = app(test).await;
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        let at_a = || json!({"org_id": tree.a.as_uuid()});
        let house = warehouse(&app, "NHANH", at_a()).await;
        let other = warehouse(&app, "MOI", at_a()).await;
        World { app, tree, house, other }
    }

    async fn command(&self, method: &str, uri: &str, body: Value) -> (u16, Value) {
        let uri = format!("/inventory{uri}");
        let (status, answer) = call(&self.app, "ada", method, &uri, "*", Some(body)).await;
        (status.as_u16(), answer)
    }

    /// Xoá sản phẩm có SKU này, rồi xoá hẳn khỏi thùng rác.
    async fn purge(&self, sku: &str) {
        let uri = format!("/catalog/products?q={sku}");
        let (status, found) = call(&self.app, "ada", "GET", &uri, "*", None).await;
        assert!(status.is_success(), "{found}");
        let product = id(&found["data"][0]);
        for uri in ["products", "trash/products"] {
            let uri = format!("/catalog/{uri}/{product}");
            let (status, answer) = call(&self.app, "ada", "DELETE", &uri, "*", None).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
        }
        drain(&self.app).await;
    }
}

async fn draft(app: &TestApp, sku: &str) -> String {
    id(&draft_at(app, sku, None, json!({})).await["variants"][0])
}

async fn dated(app: &TestApp, sku: &str) -> String {
    let facts = json!({"track_lots": true, "track_expiry": true, "shelf_life": {"value": 6, "unit": "month"}});
    id(&draft_at(app, sku, None, facts).await["variants"][0])
}

#[tokio::test]
async fn dua_ra_duoc_cho_toi_het() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, house, other) = (&world.app, &world.house, &world.other);
        let pan = draft(app, "CHAO").await;
        post(app, receipt(house, &pan, 3)).await;
        world.purge("CHAO").await;
        let rows = listed(app, "ada", "/stock").await;
        assert_eq!((&rows[0]["on_hand"], &rows[0]["available"]), (&json!(3), &json!(3)), "{rows:?}");
        let count = id(&ok(app, "ada", "POST", "/counts", Some(json!({"warehouse_id": house}))).await);
        let line = json!([{"variant_id": pan, "quantity": 1}]);
        let issue = json!({"warehouse_id": house, "kind": "issue", "reason": "internal_use", "lines": line});
        post(app, issue).await;
        let sending = json!({"from_warehouse_id": house, "to_warehouse_id": other, "lines": line});
        ok(app, "ada", "POST", "/transfers", Some(sending)).await;
        let gone = (404, "inventory.variant_not_found");
        refused(app, "ada", "POST", "/movements", Some(receipt(house, &pan, 1)), gone).await;
        let lines = json!({"lines": [{"variant_id": pan, "counted": 0}]});
        ok(app, "ada", "PUT", &format!("/counts/{count}/lines"), Some(lines)).await;
        ok(app, "ada", "POST", &format!("/counts/{count}/post"), Some(json!({}))).await;
        assert_eq!(numbers(app, house, &pan).await.0, 0);
        // Chưa từng có hàng đó ở kho này thì vẫn là không có.
        let none = json!({"warehouse_id": other, "reason": "loss", "lines": [{"variant_id": Uuid::now_v7(), "quantity": -1}]});
        refused(app, "ada", "POST", "/adjustments", Some(none), gone).await;
        audit(app).await;
    })
    .await
    .unwrap();
}

/// Phiếu kiểm đang mở có dòng "tìm thấy" của hàng mà kho này chưa từng có sổ, rồi hàng đó bị xoá hẳn: bỏ dòng đó (đếm 0) là chốt được các dòng khác.
#[tokio::test]
async fn phieu_kiem_bo_dong_cua_hang_da_xoa() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let (pan, odd) = (draft(app, "CHAO").await, draft(app, "LA").await);
        post(app, receipt(&world.house, &pan, 3)).await;
        let start = json!({"warehouse_id": world.house});
        let own = format!("/counts/{}", id(&ok(app, "ada", "POST", "/counts", Some(start)).await));
        let lines = json!({"lines": [{"variant_id": pan, "counted": 4}, {"variant_id": odd, "counted": 1}]});
        ok(app, "ada", "PUT", &format!("{own}/lines"), Some(lines)).await;
        world.purge("LA").await;
        let gone = (404, "inventory.variant_not_found");
        refused(app, "ada", "POST", &format!("{own}/post"), Some(json!({})), gone).await;
        let zero = json!({"lines": [{"variant_id": odd, "counted": 0}]});
        ok(app, "ada", "PUT", &format!("{own}/lines"), Some(zero)).await;
        ok(app, "ada", "POST", &format!("{own}/post"), Some(json!({}))).await;
        assert_eq!(numbers(app, &world.house, &pan).await.0, 4);
        audit(app).await;
    })
    .await
    .unwrap();
}

/// Hàng theo hạn đã bị xoá hẳn: lô mới vẫn phải có hạn.
#[tokio::test]
async fn lo_moi_van_phai_co_han() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let milk = dated(app, "SUA").await;
        post(app, lot_receipt(&world.house, &milk, 2, "L1", "2099-01-01")).await;
        let fix = || json!({"warehouse_id": world.house, "reason": "found", "lines": [{"variant_id": milk, "quantity": 1, "lot": {"code": "L2"}}]});
        assert_eq!(world.command("POST", "/adjustments", fix()).await.0, 422);
        world.purge("SUA").await;
        let (status, answer) = world.command("POST", "/adjustments", fix()).await;
        let missing = vec!["lines.0.lot.expires_on:required".to_owned()];
        assert_eq!((status, problems(&answer)), (422, missing));
    })
    .await
    .unwrap();
}

/// Hàng có đặt ngưỡng, đã xoá hẳn và đã xuất hết: tắt được ngưỡng, không thì danh sách cần nhập báo mãi một món không nhập được.
#[tokio::test]
async fn nguong_tat_duoc() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let pan = draft(app, "CHAO").await;
        post(app, receipt(&world.house, &pan, 3)).await;
        let uri = format!("/warehouses/{}/stock/{pan}/settings", world.house);
        ok(app, "ada", "PUT", &uri, Some(json!({"low_threshold": 5, "location": "A-01"}))).await;
        world.purge("CHAO").await;
        post(app, json!({"warehouse_id": world.house, "kind": "issue", "reason": "internal_use", "lines": [{"variant_id": pan, "quantity": 3}]})).await;
        assert_eq!(listed(app, "ada", "/reorder").await.len(), 1);
        let (status, answer) = world.command("PUT", &uri, json!({})).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(listed(app, "ada", "/reorder").await.len(), 0);
    })
    .await
    .unwrap();
}

/// Hàng mà `catalog` không còn biết thì không sang kho của nút khác chưa từng có nó.
#[tokio::test]
async fn khong_sang_kho_cua_nut_khac() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let low = warehouse(app, "THAP", json!({"org_id": world.tree.a1.as_uuid()})).await;
        let pan = draft(app, "CHAO").await;
        post(app, receipt(&world.house, &pan, 3)).await;
        world.purge("CHAO").await;
        let body = json!({"from_warehouse_id": world.house, "to_warehouse_id": low, "lines": [{"variant_id": pan, "quantity": 1}]});
        let (status, answer) = world.command("POST", "/transfers", body).await;
        assert_eq!(status, 404, "{answer}");
    })
    .await
    .unwrap();
}
