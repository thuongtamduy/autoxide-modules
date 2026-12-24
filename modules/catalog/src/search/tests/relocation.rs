//! Tách một nhánh rồi gộp về, và chuyển nút: thứ tự theo giá và ô tìm ở khách nhận phải đúng sau khi job chạy.

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::tenancy::{OrgTree, root_of};
use autoxide_testkit::relocation_violations;
use uuid::Uuid;

use super::*;
use crate::price_plans::tests::{at, variant};
use crate::price_spans::tests::every_write::exact;
use crate::public_list::tests::walk;
use crate::search::refresh::{Moved, Refresher, UNIT_MOVED};
use crate::tests::ALL;

#[tokio::test]
async fn tach_roi_gop() {
    TestDatabase::run(async |test| {
        test.clock().set(at(8, 0));
        let boss = || Principal::new(Uuid::from_u128(0xada), ALL.map(str::to_owned));
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned(root_of(acme.id())).plant(&app, Some("acme")).await;
        let brand = json!({"name": "Hãng Chung", "org_id": tree.root.as_uuid()});
        let brand = id(&ok(&app, "POST", "/brands", Some(brand)).await);
        ok(&app, "POST", "/synonyms", terms(&["chảo", "pan"])).await;
        settle(&app).await;
        for (name, amount) in [("Chảo một", 100), ("Chảo hai", 200)] {
            let mut body = simple(name, &format!("C{amount}"));
            body["org_id"] = json!(tree.a.as_uuid());
            body["brand_id"] = json!(brand);
            body["variants"][0]["price"] = json!({"amount_minor": amount});
            let made = on_sale(&app, "ada", body).await;
            if amount == 200 {
                let sale = json!({"starts_at": at(9, 0), "ends_at": at(10, 0), "items": [{"variant_id": variant(&made), "amount_minor": 50}]});
                ok(&app, "POST", "/price-changes", Some(sale)).await;
            }
        }
        let list = async |tenant: &str, query: &str| -> Vec<(String, i64)> {
            let uri = format!("/api/v1/catalog/public/products?locale=vi{query}");
            let answer = app.get(&uri).header("autoxide-tenant", tenant).send().await.unwrap();
            let body: Value = answer.json();
            let rows = body["data"].as_array().unwrap_or_else(|| panic!("{body}")).iter();
            rows.map(|one| {
                let price = one["price_from"]["amount_minor"].as_i64().unwrap();
                (one["name"].as_str().unwrap().to_owned(), price)
            })
            .collect()
        };
        let named = |first: (&str, i64), second: (&str, i64)| {
            vec![(first.0.to_owned(), first.1), (second.0.to_owned(), second.1)]
        };
        let (usual, sale) = (
            named(("Chảo một", 100), ("Chảo hai", 200)),
            named(("Chảo hai", 50), ("Chảo một", 100)),
        );
        assert_eq!(list("acme", "&sort=price").await, usual);

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        settle(&app).await;
        assert_eq!(list("acme", "&sort=price").await, []);
        assert_eq!(list("acme-a", "&sort=price").await, usual);
        for (slug, step) in [("acme", "khách cũ"), ("acme-a", "khách mới")] {
            exact(&app.tenant(slug).await.unwrap(), step).await;
        }
        test.clock().set(at(9, 30));
        assert_eq!(list("acme-a", "&sort=price").await, sale);
        // Từ đồng nghĩa và hãng ở nút trên (hàng của nhánh đang mang nó) được chép theo.
        assert_eq!(list("acme-a", "&q=pan").await.len(), 2);
        assert_eq!(list("acme-a", "&q=hang%20chung").await.len(), 2);
        assert_eq!(ok_as(&app, "north", "GET", "/synonyms", None).await[0]["terms"], json!(["chảo", "pan"]));

        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        settle(&app).await;
        assert_eq!(list("acme", "&sort=price").await, sale);
        assert_eq!(list("acme", "&q=hang%20chung").await.len(), 2);
        exact(&app.tenant("acme").await.unwrap(), "gộp lại").await;
    })
    .await
    .unwrap();
}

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
        let jobs = autoxide_kernel::job::JobQueue::new("catalog");
        let event = Delivered::new(tenant.clone(), "organizations", UNIT_MOVED, json!({}));
        Moved(Refresher::new(jobs)).handle(&event).await.unwrap();
        settle(app).await;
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
