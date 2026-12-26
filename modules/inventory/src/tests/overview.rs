//! Ô tìm kiếm chung, số liệu tổng quan, và khai trường cho `moderation`.

use autoxide_kernel::access::Scope;
use moderation::api::testing::undeclared;

use super::*;
use crate::moderation::Declared;

async fn found(app: &TestApp, who: &str, q: &str) -> Vec<String> {
    let (status, body) =
        call(app, who, "GET", &format!("/kernel/find?limit=20&q={q}"), "*", None).await;
    assert!(status.is_success(), "{body}");
    assert_eq!(body["data"]["incomplete"], json!([]), "{body}");
    let mut found = Vec::new();
    for group in body["data"]["groups"].as_array().unwrap() {
        let kind = group["kind"].as_str().unwrap();
        if let Some(kind) = kind.strip_prefix("inventory.") {
            for item in group["items"].as_array().unwrap() {
                found.push(format!(
                    "{kind} {} {}",
                    item["title"].as_str().unwrap(),
                    item["subtitle"].as_str().unwrap_or("-")
                ));
            }
        }
    }
    found.sort();
    found
}

/// (sắp hết, đã hết) như `who` thấy.
async fn figures(app: &TestApp, who: &str) -> (Option<i64>, Option<i64>) {
    let (status, body) = call(app, who, "GET", "/kernel/figures?limit=100", "*", None).await;
    assert!(status.is_success(), "{body}");
    let of = |wanted: &str| {
        let one = body["data"].as_array().unwrap().iter().find(|one| one["id"] == wanted)?;
        assert_eq!(one["available"], true, "{one}");
        one["count"].as_i64()
    };
    (of("inventory.low_stock"), of("inventory.out_of_stock"))
}

#[tokio::test]
async fn tim_va_dem_dung_pham_vi() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let read = [("inventory.read", Scope::Subtree)];
        let app = builder(test)
            .member("north", 0x1, tree.a, &read)
            .member("south", 0x2, tree.b, &read)
            .user("web", 0x3, &["catalog.read"])
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let a = warehouse(&app, "KHO-A", json!({"name": "Kho Đống Đa", "org_id": tree.a.as_uuid()})).await;
        let b = warehouse(&app, "KHO-B", json!({"name": "Kho Đà Lạt", "org_id": tree.b.as_uuid()})).await;
        let (pan, milk) = (goods(&app, "CHAO").await, milk(&app, "SUA").await);
        post(&app, lot_receipt(&a, &milk, 5, "LO-77", "2099-01-01")).await;
        post(&app, lot_receipt(&b, &milk, 5, "LO-77", "2098-01-01")).await;
        assert_eq!(found(&app, "ada", "da%20lat").await, ["warehouse Kho Đà Lạt KHO-B"]);
        assert_eq!(found(&app, "ada", "lo-77").await, ["lot LO-77 KHO-A · 2099-01-01", "lot LO-77 KHO-B · 2098-01-01"]);
        assert_eq!(found(&app, "north", "lo-77").await, ["lot LO-77 KHO-A · 2099-01-01"]);
        assert_eq!(found(&app, "north", "kho").await, ["warehouse Kho Đống Đa KHO-A"]);
        assert_eq!(found(&app, "web", "kho").await, Vec::<String>::new());

        for house in [&a, &b] {
            post(&app, receipt(house, &pan, 2)).await;
            ok(&app, "ada", "PUT", &format!("/warehouses/{house}/stock/{pan}/settings"), Some(json!({"low_threshold": 2}))).await;
        }
        post(&app, adjustment(&b, &pan, -2)).await;
        for (who, expected) in [("ada", (1, 1)), ("north", (1, 0)), ("south", (0, 1))] {
            assert_eq!(figures(&app, who).await, (Some(expected.0), Some(expected.1)), "{who}");
        }
        assert_eq!(figures(&app, "web").await, (None, None));
        // Kho đã tắt thì hàng hết ở đó không còn là việc phải làm.
        let off = json!({"code": "KHO-B", "name": "x", "active": false, "priority": 1, "serves": "own_unit", "allow_backorder": false});
        ok(&app, "ada", "PUT", &format!("/warehouses/{b}"), Some(off)).await;
        assert_eq!(figures(&app, "ada").await, (Some(1), Some(0)));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let document = serde_json::to_value(app.openapi()).unwrap();
        assert_eq!(undeclared(&document, "inventory", &[&Declared]), Vec::<String>::new());
    })
    .await
    .unwrap();
}
