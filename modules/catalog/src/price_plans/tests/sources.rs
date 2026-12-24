//! Thứ tự ưu tiên trên database thật: nút, tạm thời, bảng giá; và bảng giá.

use autoxide_kernel::currency::Currency;

use super::*;

#[tokio::test]
async fn nut_gan_nhat_thang() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        world.go(at(9, 0));
        let own = |org: autoxide_kernel::tenancy::OrgId, amount: i64| {
            json!({"org_id": org.as_uuid(), "items": [{"variant_id": variant(&pan), "amount_minor": amount}]})
        };
        world.change(own(world.tree.a, 95_000)).await;
        let everywhere = async |a: i64, a1: i64, b: i64, whole: i64| {
            for (site, amount) in [(Some("a"), a), (Some("a1"), a1), (Some("b"), b), (None, whole)] {
                assert_eq!(world.pays(&pan, site).await.amount, amount, "{site:?}");
            }
        };
        everywhere(95_000, 95_000, 100_000, 100_000).await;
        world.change(own(world.tree.a1, 97_000)).await;
        // Đợt giảm cả khách không đè lên giá riêng của cửa hàng.
        let mut sale = own(world.tree.root, 60_000);
        sale["ends_at"] = json!(at(12, 0));
        world.change(sale).await;
        everywhere(95_000, 97_000, 60_000, 60_000).await;
        // Đặt lại giá riêng: thay giá cũ, không để lại hai giá.
        world.go(at(9, 10));
        world.change(own(world.tree.a1, 96_000)).await;
        everywhere(95_000, 96_000, 60_000, 60_000).await;
        let uri = format!("/price-plans?state=active&org_id={}", world.tree.a1.as_uuid());
        let active = ok(&world.app, "GET", &uri, None).await;
        assert_eq!(active.as_array().unwrap().len(), 1);
        // Dừng nó: về giá nút trên, không về giá cũ của cửa hàng.
        let stop = json!({"ids": [active[0]["id"]]});
        let stopped = ok(&world.app, "POST", "/price-plans/stop", Some(stop.clone())).await;
        assert_eq!(stopped["plans"][0]["state"], "ended");
        everywhere(95_000, 95_000, 60_000, 60_000).await;
        refused(&world.app, "POST", "/price-plans/stop", Some(stop), (409, "catalog.price_plan_over")).await;

        // Hàng của A: website cả khách bán theo giá của A.
        let mut body = simple("Riêng A", "RA");
        body["org_id"] = json!(world.tree.a.as_uuid());
        let local = on_sale(&world.app, "ada", body).await;
        let sale = json!({"ends_at": at(12, 0), "items": [{"variant_id": variant(&local), "amount_minor": 50_000}]});
        assert_eq!(world.change(sale).await[0]["org_id"], json!(world.tree.a.as_uuid()));
        assert_eq!(world.pays(&local, None).await.amount, 50_000);
        assert_eq!(world.pays(&local, Some("a1")).await.amount, 50_000);
        assert!(world.charged(&local, world.tree.b, None).await.is_none());
        // Giá ở nút không bán hàng đó: báo như không có hàng.
        for org in [world.tree.b, world.tree.root] {
            let body = json!({"org_id": org.as_uuid(), "items": [{"variant_id": variant(&local), "amount_minor": 1}]});
            let answer = refused(&world.app, "POST", "/price-changes", Some(body), (422, "validation_failed")).await;
            assert_eq!(crate::tests::problems(&answer), ["items[0].variant_id:not_found"]);
        }
        // Giá người mua trả và nó ở đâu ra.
        let uri = format!("/unit-prices?product_id={}&org_id={}", id(&pan), world.tree.a1.as_uuid());
        let unit = ok(&world.app, "GET", &uri, None).await;
        assert_eq!(
            (&unit["variants"][0]["amount_minor"], &unit["variants"][0]["org_id"]),
            (&json!(95_000), &json!(world.tree.a.as_uuid()))
        );
        let uri = format!("/unit-prices?product_id={}&org_id={}", id(&local), world.tree.b.as_uuid());
        refused(&world.app, "GET", &uri, None, (404, "catalog.product_not_found")).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bang_gia() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, pan) = (&world.app, world.product("Chảo").await);
        let list = ok(app, "POST", "/price-lists", Some(json!({"name": " Khách sỉ "}))).await;
        assert_eq!((&list["name"], &list["active"]), (&json!("Khách sỉ"), &json!(true)));
        let list_id: Uuid = id(&list).parse().unwrap();
        let uri = format!("/price-lists/{list_id}");
        world
            .change(json!({"price_list_id": list_id, "items": [{"variant_id": variant(&pan), "amount_minor": 80_000}]}))
            .await;
        let price = async |list: Option<Uuid>| {
            let charged = world.charged(&pan, world.tree.a1, list).await.unwrap();
            (charged.amount_minor, charged.compare_at_minor, charged.price_list_id)
        };
        // Website và người ngoài nhóm không thấy giá của bảng.
        assert_eq!(world.pays(&pan, Some("a1")).await, paid(100_000, None));
        assert_eq!(price(Some(list_id)).await, (80_000, Some(100_000), Some(list_id)));
        assert_eq!(price(Some(Uuid::now_v7())).await, (100_000, None, None), "bảng không có");
        // Mọi người đang mua rẻ hơn bảng: người trong nhóm cũng được giá đó.
        world.go(at(9, 0));
        world
            .change(json!({"ends_at": at(10, 0), "items": [{"variant_id": variant(&pan), "amount_minor": 70_000}]}))
            .await;
        assert_eq!(price(Some(list_id)).await, (70_000, Some(100_000), None));
        world.go(at(10, 0));
        assert_eq!(price(Some(list_id)).await.0, 80_000);
        // Cộng theo số tiền trên bảng là cộng vào giá của bảng.
        let raised = world
            .change(json!({"price_list_id": list_id, "items": [{"variant_id": variant(&pan), "change_minor": 5_000}]}))
            .await;
        assert_eq!((&raised[0]["before_minor"], &raised[0]["amount_minor"]), (&json!(80_000), &json!(85_000)));
        // Tắt bảng: không ai được giá đó nữa, ngay lập tức. Đã có giá thì không xoá được.
        ok(app, "PATCH", &uri, Some(json!({"active": false}))).await;
        assert_eq!(price(Some(list_id)).await, (100_000, None, None));
        refused(app, "DELETE", &uri, None, (409, "catalog.price_list_in_use")).await;
        let empty = ok(app, "POST", "/price-lists", Some(json!({"name": "Bỏ"}))).await;
        let (status, _) = send(app, "ada", "DELETE", &format!("/price-lists/{}", id(&empty)), "*", None).await;
        assert_eq!(status.as_u16(), 204);
        refused(app, "DELETE", &format!("/price-lists/{}", id(&empty)), None, (404, "catalog.price_list_not_found")).await;
        assert_eq!(ok(app, "GET", "/price-lists", None).await.as_array().unwrap().len(), 1);
        // Bảng của A không dùng được ở nút gốc hay ở B.
        let of_a = json!({"name": "Của A", "org_id": world.tree.a.as_uuid()});
        let of_a = id(&ok(app, "POST", "/price-lists", Some(of_a)).await);
        for org in [None, Some(world.tree.b.as_uuid())] {
            let body = json!({"org_id": org, "price_list_id": of_a, "items": [{"variant_id": variant(&pan), "amount_minor": 1}]});
            let answer = refused(app, "POST", "/price-changes", Some(body), (422, "validation_failed")).await;
            assert_eq!(crate::tests::problems(&answer), ["price_list_id:not_found"]);
        }
    })
    .await
    .unwrap();
}

/// Giá niêm yết là điều kiện bán: tiền tệ khác, hay giá chưa gồm thuế, thì giá riêng không làm hàng bán được.
#[tokio::test]
async fn khong_co_gia_niem_yet_thi_khong_ban() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        let body = json!({"currency": "usd", "org_id": world.tree.a.as_uuid(), "items": [{"variant_id": variant(&pan), "amount_minor": 500}]});
        let answer = refused(&world.app, "POST", "/price-changes", Some(body.clone()), (422, "validation_failed")).await;
        assert_eq!(crate::tests::problems(&answer), ["items[0].variant_id:no_list_price"]);
        // Đặt giá niêm yết USD qua cùng lệnh thì được, rồi giá riêng được.
        world.change(json!({"currency": "USD", "items": [{"variant_id": variant(&pan), "amount_minor": 600}]})).await;
        world.change(body).await;
        let ids = [variant(&pan)];
        let catalog = world.app.api::<dyn Catalog>().unwrap();
        let price = async |org| {
            let query = PriceQuery::new(org, Currency::USD, &ids);
            catalog.list_prices(&world.app.default_tenant(), query).await.unwrap()[0].amount_minor
        };
        assert_eq!((price(world.tree.a1).await, price(world.tree.b).await), (500, 600));
        assert_eq!(world.pays(&pan, Some("a")).await.amount, 100_000, "tiền tệ nào giá nấy");
    })
    .await
    .unwrap();
}

/// Số truy vấn không theo số ID, dù có đủ loại giá.
#[tokio::test]
async fn so_truy_van_khong_theo_so_id() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let mut ids = Vec::new();
        for number in 0..8 {
            ids.push(variant(&world.product(&format!("H{number}")).await));
        }
        let list = id(&ok(&world.app, "POST", "/price-lists", Some(json!({"name": "Sỉ"}))).await);
        let items = |amount: i64| {
            ids.iter()
                .map(|id| json!({"variant_id": id, "amount_minor": amount}))
                .collect::<Vec<_>>()
        };
        world.change(json!({"org_id": world.tree.a.as_uuid(), "items": items(90_000)})).await;
        world.change(json!({"ends_at": at(9, 0), "items": items(80_000)})).await;
        world.change(json!({"price_list_id": list, "items": items(70_000)})).await;
        let (tenant, catalog) =
            (world.app.default_tenant(), world.app.api::<dyn Catalog>().unwrap());
        let ask = async |ids: &[Uuid]| {
            let query = PriceQuery::new(world.tree.a1, Currency::VND, ids);
            let query = query.for_price_list(list.parse().unwrap());
            let (found, statements) =
                world.app.statements(catalog.list_prices(&tenant, query)).await;
            let found = found.unwrap();
            assert!(found.iter().all(|one| one.amount_minor == 70_000), "{found:?}");
            (found.len(), statements.len())
        };
        let (one, all) = (ask(&ids[..1]).await, ask(&ids).await);
        assert_eq!((one.0, all.0, all.1), (1, 8, one.1));
    })
    .await
    .unwrap();
}
