//! Tách một nhánh thành khách riêng rồi gộp về, THẬT: quy tắc, nhóm, giấy tờ đi đúng chỗ, và lượt kiểm chạy ở cả hai khách.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::root_of;
use autoxide_testkit::{TestApp, TestDatabase, relocation_violations};
use serde_json::json;

use super::*;
use crate::rules::tests::{every, morning};
use crate::tests::{Tree, id, ok_as};

#[tokio::test]
async fn tach_khach_thi_moi_ben_tu_kiem_hang_cua_minh() {
    TestDatabase::run(async |test| {
        test.clock().set(morning(1, 2));
        let boss = || Principal::new(uuid::Uuid::from_u128(0xada), every().into_iter().map(str::to_owned));
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned(root_of(acme.id())).plant(&app, Some("acme")).await;
        let world = World { app, tree };
        let (app, tree) = (&world.app, &world.tree);
        let of_a = json!(tree.a.as_uuid());
        // Danh mục, nhóm, thuộc tính riêng của A; quy tắc giấy tờ của A.
        let own = json!({"org_id": of_a, "translations": [{"locale": "vi", "name": "Riêng"}]});
        let own = id(&ok(app, "POST", "/categories", Some(own)).await);
        ok(app, "PUT", &format!("/categories/{own}/rule-groups"), Some(json!({"groups": ["label-other"]}))).await;
        ok(app, "POST", "/rules/attributes", Some(json!({"org_id": of_a}))).await;
        world.rule(json!({"kind": "document", "document_kind": "giay", "reason": "x", "org_id": of_a})).await;
        // Quy tắc, danh mục và nhóm của nó ở nút gốc: nhánh vẫn phải theo sau khi tách nên chúng được chép sang.
        world.rule(json!({"kind": "min_age", "years": 16, "reason": "ca-khach"})).await;
        let shared = world.grouped("Chung", &["label-other"]).await;
        let general = ["xuat-xu", "don-vi-chiu-trach-nhiem", "dia-chi-chiu-trach-nhiem"];
        let mut made = Vec::new();
        for (name, sku, category) in [("Một", "MOT", &own), ("Hai", "HAI", &shared)] {
            let mut body = crate::tests::simple(name, sku);
            body["org_id"] = of_a.clone();
            body["category_ids"] = json!([category]);
            let product = ok(app, "POST", "/products", Some(body)).await;
            world.fill(&product, &general).await;
            made.push(product);
        }
        let paper = json!({"kind": "giay", "number": "1", "issuer": "x", "org_id": of_a, "expires_on": "2027-02-20",
            "product_ids": [id(&made[0]), id(&made[1])]});
        ok(app, "POST", "/documents", Some(paper)).await;
        for product in &made {
            world.open(product).await;
        }

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        let settle = async || {
            let dispatcher = app.modules().dispatcher().unwrap();
            while dispatcher.run_once().await.unwrap() > 0 {}
        };
        settle().await;
        start_of_day(&world).await;
        // Khách mới: giấy, quy tắc, nhóm đi theo hay được chép, nên chỉ còn chuyện giấy sắp hết hạn.
        let rules = ok_as(app, "north", "GET", "/rules", None).await;
        assert_eq!(rules.as_array().unwrap().len(), 2, "{rules}");
        assert!(rules.to_string().contains("ca-khach"), "{rules}");
        let documents = ok_as(app, "north", "GET", "/documents", None).await;
        assert_eq!(documents[0]["product_ids"].as_array().unwrap().len(), 2, "{documents}");
        let found = ok_as(app, "north", "GET", "/sale-issues?order=asc", None).await;
        let of = |product: &serde_json::Value| {
            let found = found.as_array().unwrap().iter().find(|one| one["product_id"] == product["id"]);
            let problems = found.unwrap()["problems"].as_array().unwrap().iter();
            problems.map(|one| one["code"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(of(&made[0]), ["expired"]);
        assert_eq!(of(&made[1]), ["expired"], "danh mục chung và nhóm nhãn của nó sang cùng");
        assert_eq!(ok(app, "GET", "/sale-issues", None).await, json!([]));
        // Lượt kiểm của khách mới tự chạy ở ngày giấy hết hạn, không cần job nào mang theo.
        world.go(morning(21, 2));
        start_of_day(&world).await;
        for product in &made {
            let uri = format!("/products/{}", id(product));
            assert_eq!(ok_as(app, "north", "GET", &uri, None).await["status"], "inactive");
        }
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        settle().await;
        start_of_day(&world).await;
        let back = ok(app, "GET", "/sale-issues?state=stopped", None).await;
        assert_eq!(back.as_array().unwrap().len(), 2, "{back}");
    })
    .await
    .unwrap();
}
