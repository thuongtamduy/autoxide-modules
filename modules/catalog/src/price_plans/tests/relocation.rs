//! Tách một nhánh thành khách riêng rồi gộp về, THẬT: giá riêng và sổ đi đúng chỗ, giá hẹn giờ vẫn lên đúng giờ và job vẫn ghi sổ.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_testkit::relocation_violations;

use super::*;

#[tokio::test]
async fn gia_hen_gio_di_theo_hang() {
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
        let mut body = simple("Của A", "CA");
        body["org_id"] = json!(tree.a.as_uuid());
        let moved = on_sale(&app, "ada", body).await;
        let shared = on_sale(&app, "ada", simple("Chung", "CH")).await;
        let list = json!({"name": "Sỉ", "org_id": tree.a.as_uuid()});
        let list = id(&ok(&app, "POST", "/price-lists", Some(list)).await);
        let change = async |product: &Value, amount: i64, more: Value| {
            let mut body =
                json!({"items": [{"variant_id": variant(product), "amount_minor": amount}]});
            for (key, value) in more.as_object().unwrap() {
                body[key] = value.clone();
            }
            ok(&app, "POST", "/price-changes", Some(body)).await
        };
        // Hàng của A: bảng giá, đợt giảm rồi giá niêm yết mới, đều hẹn sau khi tách. Hàng chung: giá riêng của A.
        change(&moved, 60_000, json!({"price_list_id": list})).await;
        change(&moved, 70_000, json!({"starts_at": at(10, 0), "ends_at": at(11, 0)})).await;
        change(&moved, 90_000, json!({"starts_at": at(12, 0)})).await;
        change(&shared, 95_000, json!({"org_id": tree.a.as_uuid()})).await;
        change(&shared, 85_000, json!({"starts_at": at(10, 0)})).await;

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        let settle = async || {
            let dispatcher = app.modules().dispatcher().unwrap();
            while dispatcher.run_once().await.unwrap() > 0 {}
            while app.run_jobs().await.unwrap() > 0 {}
        };
        settle().await;
        let price = async |tenant: &TenantContext, product: &Value, list: Option<&str>| {
            let ids = [variant(product)];
            let mut query = PriceQuery::new(root_of(tenant.id()), Currency::VND, &ids);
            if let Some(list) = list {
                query = query.for_price_list(list.parse().unwrap());
            }
            let catalog = app.api::<dyn Catalog>().unwrap();
            let prices = catalog.list_prices(tenant, query).await.unwrap();
            prices.first().map(|price| (price.amount_minor, price.compare_at_minor))
        };
        assert_eq!(price(&north, &moved, Some(&list)).await, Some((60_000, Some(100_000))));
        test.clock().set(at(10, 0));
        assert_eq!(
            price(&north, &moved, None).await,
            Some((70_000, None)),
            "đúng giờ, chưa cần job"
        );
        settle().await;
        assert_eq!(price(&north, &moved, None).await, Some((70_000, Some(100_000))));
        // Hàng chung ở lại khách cũ cùng giá hẹn giờ của nó, và job của khách cũ vẫn chạy.
        let old = app.tenant("acme").await.unwrap();
        assert_eq!(price(&old, &shared, None).await, Some((85_000, None)));
        let uri = format!("/products/{}", id(&shared));
        assert_eq!(
            ok(&app, "GET", &uri, None).await["variants"][0]["prices"][0]["amount_minor"],
            85_000
        );
        assert_eq!(price(&north, &shared, None).await, None);
        assert_eq!(price(&old, &moved, None).await, None);
        let uri = format!("/price-history?product_id={}", id(&moved));
        assert_eq!(ok_as(&app, "north", "GET", &uri, None).await.as_array().unwrap().len(), 3);
        assert_eq!(ok(&app, "GET", &uri, None).await, json!([]));

        // Gộp về lúc còn giá chưa tới giờ: nó vẫn lên, và được ghi sổ ở khách nhận.
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        test.clock().set(at(12, 0));
        settle().await;
        let uri = format!("/products/{}", id(&moved));
        assert_eq!(
            ok(&app, "GET", &uri, None).await["variants"][0]["prices"][0]["amount_minor"],
            90_000
        );
        let uri = format!("/price-history?product_id={}&order=asc", id(&moved));
        let lines = ok(&app, "GET", &uri, None).await;
        let amounts: Vec<Option<i64>> =
            lines.as_array().unwrap().iter().map(|one| one["amount_minor"].as_i64()).collect();
        assert_eq!(amounts, [Some(100_000), Some(60_000), Some(70_000), None, Some(90_000)]);
    })
    .await
    .unwrap();
}
