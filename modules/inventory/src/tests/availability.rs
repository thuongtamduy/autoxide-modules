//! Bán được bao nhiêu: kho nào phục vụ nơi nào, combo, website, số câu truy vấn không theo số biến thể.

use super::*;
use crate::api::{StockLevel, StockQuery};

/// Kho gốc phục vụ xuống, kho riêng của A, của B (mở cho mọi nơi) và của A1.
struct Chain {
    app: TestApp,
    tree: Tree,
    pan: String,
}

async fn chain(test: &TestDatabase) -> Chain {
    let app = app(test).await;
    let tree = Tree::planned().plant(&app.default_tenant()).await;
    let pan = goods(&app, "CHAO").await;
    for (code, org, serves, quantity) in [
        ("GOC", tree.root, "units_below", 1),
        ("GOC-RIENG", tree.root, "own_unit", 10),
        ("A", tree.a, "own_unit", 100),
        ("B", tree.b, "everyone", 1000),
        ("A1", tree.a1, "units_below", 10_000),
    ] {
        let house = warehouse(&app, code, json!({"org_id": org.as_uuid(), "serves": serves})).await;
        post(&app, receipt(&house, &pan, quantity)).await;
    }
    Chain { app, tree, pan }
}

#[tokio::test]
async fn kho_phuc_vu_noi_nao() {
    TestDatabase::run(async |test| {
        let Chain { app, tree, pan } = chain(test).await;
        let ids = [uuid(&pan), uuid(&pan), Uuid::now_v7()];
        for (org, expected) in
            [(tree.root, 1011), (tree.a, 1101), (tree.a1, 11_001), (tree.b, 1001)]
        {
            let query = StockQuery::new(org, &ids);
            let found = orders(&app).availability(&app.default_tenant(), query).await.unwrap();
            // Lặp lại tính một lần, ID lạ bị bỏ.
            assert_eq!(
                (found.len(), found[0].available, found[0].level),
                (1, expected, StockLevel::InStock)
            );
        }
        let many = vec![Uuid::nil(); crate::api::MAX_IDS + 1];
        let query = StockQuery::new(tree.root, &many);
        let error = orders(&app).availability(&app.default_tenant(), query).await.unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        let uri = format!("/availability?variant_ids={pan}&org_id={}", tree.a.as_uuid());
        assert_eq!(ok(&app, "bob", "GET", &uri, None).await[0]["available"], 1101);
        refused(
            &app,
            "bob",
            "GET",
            "/availability?variant_ids=x",
            None,
            (422, "validation_failed"),
        )
        .await;

        // Nút bị khoá: kho của nó thôi bán, thứ đã giữ vẫn giao được.
        let lines = [of(&pan, 1000)];
        let request = HoldRequest::new(named("orders:1"), tree.a, &lines);
        let held =
            orders(&app).hold(&app.default_tenant(), Actor::system(), request).await.unwrap();
        assert!(matches!(held, Held::Held(_)));
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, app.default_tenant().id(), tree.b, false).await.unwrap();
        write.commit().await.unwrap();
        let ids = [uuid(&pan)];
        let query = StockQuery::new(tree.a, &ids);
        let found = orders(&app).availability(&app.default_tenant(), query).await.unwrap();
        assert_eq!(found[0].available, 101);
        orders(&app)
            .commit(&app.default_tenant(), Actor::system(), named("orders:1"))
            .await
            .unwrap();
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Một trăm biến thể tốn đúng bằng một biến thể.
#[tokio::test]
async fn so_cau_khong_theo_so_bien_the() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let variants: Vec<Value> = (0..40).map(|n| json!({"sku": format!("S{n}"), "options": {"size": format!("s{n}")}})).collect();
        let sizes: Vec<Value> = (0..40).map(|n| json!({"code": format!("s{n}"), "names": {"vi": format!("Cỡ {n}")}})).collect();
        let body = json!({"kind": "physical", "translations": [{"locale": "vi", "name": "Áo"}], "variants": variants,
            "options": [{"code": "size", "names": {"vi": "Cỡ"}, "values": sizes}]});
        let (status, made) = call(&app, "ada", "POST", "/catalog/products", "*", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let ids: Vec<Uuid> = made["data"]["variants"].as_array().unwrap().iter().map(|one| uuid(&id(one))).collect();
        let lines: Vec<Value> = ids.iter().map(|id| json!({"variant_id": id, "quantity": 2})).collect();
        post(&app, json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": lines})).await;
        let ask = async |ids: &[Uuid]| {
            let (inventory, tenant) = (orders(&app), app.default_tenant());
            let query = StockQuery::new(root(&app), ids);
            let (found, statements) = app.statements(inventory.availability(&tenant, query)).await;
            assert_eq!(found.unwrap().len(), ids.len());
            statements.len()
        };
        assert_eq!(ask(&ids[..1]).await, ask(&ids).await);
        let list = async |limit: usize| {
            let uri = format!("/inventory/stock?limit={limit}");
            let ((_, page), statements) = app.statements(call(&app, "ada", "GET", &uri, "*", None)).await;
            assert_eq!(page["data"].as_array().unwrap().len(), limit);
            statements.len()
        };
        assert_eq!(list(2).await, list(40).await);
        // Mọi danh sách khác cũng vậy: đơn mua, phiếu chuyển, sổ, số sê-ri, đề xuất nhập.
        let to = warehouse(&app, "K2", json!({})).await;
        for variant in &ids[..6] {
            let line = json!([{"variant_id": variant, "quantity": 1}]);
            let order = json!({"warehouse_id": house, "lines": line});
            ok(&app, "ada", "POST", "/purchases", Some(order)).await;
            let pieces = json!({"warehouse_id": house, "variant_id": variant, "serials": ["SN-1"]});
            ok(&app, "ada", "POST", "/serials", Some(pieces)).await;
            let sending = json!({"from_warehouse_id": house, "to_warehouse_id": to, "lines": line});
            ok(&app, "ada", "POST", "/transfers", Some(sending)).await;
            let uri = format!("/warehouses/{house}/stock/{variant}/settings");
            ok(&app, "ada", "PUT", &uri, Some(json!({"low_threshold": 9}))).await;
        }
        for uri in ["purchases", "transfers", "ledger", "serials", "reorder"] {
            let mut counts = Vec::new();
            for limit in [1, 6] {
                let uri = format!("/inventory/{uri}?limit={limit}");
                let ask = call(&app, "ada", "GET", &uri, "*", None);
                let ((_, page), statements) = app.statements(ask).await;
                assert_eq!(page["data"].as_array().unwrap().len(), limit, "{uri}: {page}");
                counts.push(statements.len());
            }
            assert_eq!(counts[0], counts[1], "{uri}");
        }
    })
    .await
    .unwrap();
}

/// Combo theo món ít nhất; dịch vụ luôn bán được; website không thấy con số và không thấy hàng nó không bán.
#[tokio::test]
async fn website_va_combo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid()}});
        let setting = json!({"value": sites.to_string()});
        let (status, answer) = call(&app, "ada", "PUT", "/kernel/settings/content.sites", "*", Some(setting)).await;
        assert!(status.is_success(), "{answer}");
        let house = warehouse(&app, "GOC", json!({"serves": "units_below"})).await;
        let shop = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid(), "serves": "own_unit"})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        let local = goods_at(&app, "RIENG", Some(tree.a), json!({})).await;
        post(&app, receipt(&house, &pan, 7)).await;
        post(&app, receipt(&shop, &lid, 2)).await;
        post(&app, receipt(&shop, &local, 1)).await;
        let set = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Bộ"}], "variants": [{"sku": "BO", "price": {"amount_minor": 5}}]});
        let (_, set) = call(&app, "ada", "POST", "/catalog/products", "*", Some(set)).await;
        let (product, set) = (id(&set["data"]), id(&set["data"]["variants"][0]));
        let inside = json!({"components": [{"variant_id": pan, "quantity": 3}, {"variant_id": lid, "quantity": 1}]});
        let uri = format!("/catalog/products/{product}/variants/{set}/components");
        call(&app, "ada", "PUT", &uri, "*", Some(inside)).await;
        let (status, answer) = call(&app, "ada", "POST", &format!("/catalog/products/{product}/put-on-sale"), "*", None).await;
        assert!(status.is_success(), "{answer}");
        let draft = json!({"kind": "physical", "translations": [{"locale": "vi", "name": "Nháp"}], "variants": [{"sku": "NHAP"}]});
        let (_, draft) = call(&app, "ada", "POST", "/catalog/products", "*", Some(draft)).await;
        let draft = id(&draft["data"]["variants"][0]);
        post(&app, receipt(&house, &draft, 5)).await;

        let ids = [uuid(&set)];
        let query = StockQuery::new(tree.a, &ids);
        let found = orders(&app).availability(&app.default_tenant(), query).await.unwrap();
        assert_eq!((found[0].available, found[0].can_sell(2), found[0].can_sell(3)), (2, true, false));

        let asked = async |site: &str| {
            let uri = format!("/api/v1/inventory/public/availability?variant_ids={pan},{lid},{local},{set},{draft},{}{site}", Uuid::now_v7());
            let answer = app.get(&uri).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert!(answer.header("cache-control").contains("max-age"), "{}", answer.header("cache-control"));
            let names = [(&pan, "chao"), (&lid, "vung"), (&local, "rieng"), (&set, "bo"), (&draft, "NHAP")];
            let body: Value = answer.json();
            let mut seen: Vec<String> = body["data"].as_array().unwrap().iter().map(|one| {
                // Chỉ hai trường: không con số, không kho nào.
                assert_eq!(one.as_object().unwrap().len(), 2, "{one}");
                let name = names.iter().find(|(id, _)| one["variant_id"] == id.as_str()).unwrap().1;
                format!("{name} {}", one["status"].as_str().unwrap())
            }).collect();
            seen.sort();
            seen
        };
        assert_eq!(asked("&site=a").await, ["bo in_stock", "chao in_stock", "rieng in_stock", "vung in_stock"]);
        assert_eq!(asked("&site=b").await, ["bo out_of_stock", "chao in_stock", "vung out_of_stock"]);
        assert_eq!(asked("").await, ["bo out_of_stock", "chao in_stock", "rieng out_of_stock", "vung out_of_stock"]);
        let missing = app.get(&format!("/api/v1/inventory/public/availability?variant_ids={pan}&site=zz")).send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}
