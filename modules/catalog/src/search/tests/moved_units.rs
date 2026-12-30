//! Chuyển nút: thứ tự theo giá và ô tìm phải đúng sau khi job chạy.

use autoxide_kernel::tenancy::OrgTree;

use super::*;
use crate::price_plans::tests::{at, variant};
use crate::price_spans::tests::every_write::exact;
use crate::public_list::tests::walk;

/// Cửa hàng A1 chuyển từ A sang B: giá riêng của A thôi áp dụng cho nó. Bảng giá theo khoảng giờ được tính lại khi event tới.
#[tokio::test]
async fn chuyen_nut() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let made = world.product("Áo").await;
        let set = async |unit: autoxide_kernel::tenancy::OrgId, amount: i64, more: Value| {
            let mut body = json!({"org_id": unit.as_uuid(), "items": [{"variant_id": variant(&made), "amount_minor": amount}]});
            for (key, value) in more.as_object().unwrap() {
                body[key] = value.clone();
            }
            ok(app, "POST", "/price-changes", Some(body)).await;
        };
        set(tree.a, 80_000, json!({})).await;
        // A1 chỉ có một đợt sắp tới, nên bây giờ nó theo giá của A.
        set(tree.a1, 10_000, json!({"starts_at": at(20, 0)})).await;
        let price = async || {
            let all = walk(app, "&sort=price&site=a1").await;
            all.iter().find(|(name, _)| name == "Áo").unwrap().1
        };
        assert_eq!(price().await, 80_000);
        assert_eq!(walk(app, "&price_max=90000&site=a1").await.len(), 1);
        let brand = json!({"name": "Hãng A kín", "org_id": tree.a.as_uuid()});
        let mut body = simple("Hàng A1", "RIENG-1");
        body["brand_id"] = ok(app, "POST", "/brands", Some(brand)).await["id"].clone();
        body["org_id"] = json!(tree.a1.as_uuid());
        on_sale(app, "ada", body).await;
        let by_brand = "/products?locale=vi&site=a1&q=hang%20a%20kin";
        assert_eq!(public_names(app, by_brand).await, ["Hàng A1"]);
        let tenant = app.default_tenant();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        unit_moved(app, &tenant).await;
        assert_eq!(price().await, 100_000);
        exact(&tenant, "chuyển nút").await;
        assert_eq!(walk(app, "&price_max=90000&site=a1").await, []);
        world.go(at(20, 0));
        assert_eq!(walk(app, "&price_max=90000&site=a1").await.len(), 1);
        // Hàng của A1 mang thương hiệu của A: nay không thấy nó nữa, nên tên hãng cũng không dò ra hàng.
        let site = "/products?locale=vi&site=a1&q=";
        assert_eq!(public_names(app, &format!("{site}rieng")).await, ["Hàng A1"]);
        assert_eq!(public_names(app, &format!("{site}hang%20a%20kin")).await, Vec::<String>::new());
    })
    .await
    .unwrap();
}
