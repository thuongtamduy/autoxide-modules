//! Combo theo nút tổ chức, và khi tách / gộp khách.

use autoxide_kernel::access::{Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_testkit::{TestDatabase, branch_leak_check, relocation_violations};
use uuid::Uuid;

use super::*;
use crate::api::Catalog;
use crate::tests::{ALL, Tree, ok_as, problems, public_names, send};

fn at(mut body: Value, org: OrgId) -> Option<Value> {
    body["org_id"] = json!(org.as_uuid());
    Some(body)
}

#[tokio::test]
async fn chi_dung_mon_cua_nut_minh_hay_nut_tren() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
        let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .member("north", 1, tree.a, &grants)
            .member("south", 2, tree.b, &grants)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        tree.plant(&app, None).await;
        let shared = on_sale(&app, "ada", simple("Chung", "CHUNG")).await;
        let own = on_sale(&app, "north", simple("Của A", "A")).await;
        let marker = "bi-mat-nhanh-b";
        let theirs = on_sale(&app, "south", simple(marker, "BI-MAT-B")).await;
        let made = ok_as(&app, "north", "POST", "/products", Some(combo("Bộ", "BO"))).await;
        // Món của nhánh khác báo y như không có; món của nút trên thì dùng được dù người gọi không đọc được nút trên.
        let missing = json!({"id": Uuid::now_v7()});
        let mut answers = Vec::new();
        for part in [first(&theirs), &missing] {
            let sent = parts(&[(part, 1)]);
            let (status, answer) = send(&app, "north", "PUT", &slot(&made), "*", sent).await;
            assert_eq!(
                (status.as_u16(), problems(&answer)),
                (422, vec!["components.variant_id:not_found".to_owned()])
            );
            answers.push(answer["errors"].clone());
        }
        assert_eq!(answers[0], answers[1]);
        ok_as(&app, "north", "PUT", &slot(&made), parts(&[(first(&shared), 1), (first(&own), 1)]))
            .await;
        // Combo của nút trên không chứa hàng riêng của một nhánh: nhánh khác bán combo đó mà không có món.
        let top = ok(&app, "POST", "/products", Some(combo("Bộ chung", "BC"))).await;
        let (status, _) =
            send(&app, "ada", "PUT", &slot(&top), "*", parts(&[(first(&own), 1)])).await;
        assert_eq!(status.as_u16(), 422);

        // Nhánh khác không thấy, không sửa được combo; danh sách "combo chứa món chung" chỉ có combo trong phạm vi.
        let (status, _) = send(&app, "south", "PUT", &slot(&made), "*", parts(&[])).await;
        assert_eq!(status.as_u16(), 404);
        let holding = format!("/bundles?product_id={}", id(&shared));
        for (who, count) in [("ada", 1), ("north", 1), ("south", 0)] {
            let (_, page) = send(&app, who, "GET", &holding, "*", None).await;
            assert_eq!(page["data"].as_array().unwrap().len(), count, "{who}");
        }
        for (who, hidden) in [("north", &theirs), ("south", &made)] {
            let marker = if who == "north" { marker } else { "Bộ" };
            let leaks = branch_leak_check(&app, who, marker, &[("id", id(hidden))]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
        }
        // Nút trên ngừng bán hàng chung được, dù combo của nhánh đang dùng nó.
        ok_as(&app, "north", "POST", &format!("/products/{}/put-on-sale", id(&made)), None).await;
        ok(&app, "POST", &format!("/products/{}/stop-selling", id(&shared)), None).await;
        assert!(!public_names(&app, "/products?locale=vi").await.contains(&"Bộ".to_owned()));
    })
    .await
    .unwrap();
}

/// Nhánh tách ra: combo và món riêng đi theo, món chung ở lại nên combo không bán được; gộp về thì bán lại, không phải khai lại gì.
#[tokio::test]
async fn tach_gop_khach() {
    TestDatabase::run(async |test| {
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
        let shared = on_sale(&app, "ada", at(simple("Chung", "CHUNG"), tree.root).unwrap()).await;
        let own = on_sale(&app, "ada", at(simple("Của A", "A"), tree.a).unwrap()).await;
        let made = ok(&app, "POST", "/products", at(combo("Bộ", "BO"), tree.a)).await;
        ok(&app, "PUT", &slot(&made), parts(&[(first(&shared), 2), (first(&own), 1)])).await;
        let uri = format!("/products/{}", id(&made));
        let related = json!({"goes_with": [shared["id"], own["id"]]});
        ok(&app, "PUT", &format!("{uri}/related"), Some(related)).await;
        let sold = ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        while app.deliver_events().await.unwrap() > 0 {}
        let now = ok_as(&app, "north", "GET", &uri, None).await;
        let state = |product: &Value| -> Vec<Value> {
            let own = product["variants"][0]["components"].as_array().unwrap().iter();
            own.map(|one| json!([one["variant_id"], one["quantity"], one["sellable"]])).collect()
        };
        assert_eq!(
            state(&now),
            [json!([first(&shared)["id"], 2, false]), json!([first(&own)["id"], 1, true])]
        );
        assert_eq!(now["related"], sold["related"]);
        let catalog = app.api::<dyn Catalog>().unwrap();
        let ids = [id(first(&made)).parse().unwrap()];
        assert!(!catalog.variants(&north, &ids, None).await.unwrap()[0].sellable);
        assert_eq!(catalog.bundle_components(&north, &ids).await.unwrap()[0].components.len(), 2);
        assert!(catalog.bundle_components(&acme, &ids).await.unwrap().is_empty());

        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        let back = ok(&app, "GET", &uri, None).await;
        assert_eq!((&back["variants"], &back["related"]), (&sold["variants"], &sold["related"]));
        assert!(catalog.variants(&acme, &ids, None).await.unwrap()[0].sellable);
    })
    .await
    .unwrap();
}

/// Nhánh A1 dời từ A sang B: món của A nay là hàng nhánh khác, nên combo của A1 không bán và không nói gì về nó nữa.
#[tokio::test]
async fn doi_nhanh_thi_mon_ngoai_tam_voi_nhu_da_mat() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", 0xada, &[&ALL[..], &["kernel.settings.manage"]].concat())
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let tree = Tree::planned(root_of(tenant.id())).plant(&app, None).await;
        let sites = json!({"a1": {"org_id": tree.a1.as_uuid()}}).to_string();
        let put = app.put("/api/v1/kernel/settings/content.sites").token("ada");
        assert!(put.json(json!({"value": sites})).send().await.unwrap().status_code().is_success());
        let marker = "Món của A";
        let part = on_sale(&app, "ada", at(simple(marker, "MON-A"), tree.a).unwrap()).await;
        let made = ok(&app, "POST", "/products", at(combo("Bộ", "BO"), tree.a1)).await;
        ok(&app, "PUT", &slot(&made), parts(&[(first(&part), 1)])).await;
        let uri = format!("/products/{}", id(&made));
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let ids = [id(first(&made)).parse().unwrap()];
        let state = async || {
            let catalog = app.api::<dyn Catalog>().unwrap();
            let sellable = catalog.variants(&tenant, &ids, None).await.unwrap()[0].sellable;
            let list = public_names(&app, "/products?locale=vi&site=a1").await;
            let (_, page) = crate::tests::public(&app, "/products/bo?locale=vi&site=a1").await;
            let own = ok(&app, "GET", &uri, None).await["variants"][0]["components"][0].clone();
            let listed = list.contains(&"Bộ".to_owned());
            (sellable, listed, page.to_string().contains(marker), own["sku"].clone())
        };
        // Website của cả khách không ở nút nào, nên chỉ biết món đã ra ngoài tầm với qua bảng giá theo khoảng giờ.
        let whole = async || {
            let list = public_names(&app, "/products?locale=vi").await;
            let (_, page) = crate::tests::public(&app, "/products/bo?locale=vi").await;
            (list.contains(&"Bộ".to_owned()), page["data"]["sale_status"].clone())
        };
        assert_eq!(state().await, (true, true, true, json!("MON-A")));
        assert_eq!(whole().await, (true, json!("on_sale")));
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(state().await, (false, false, false, Value::Null));
        crate::search::tests::unit_moved(&app, &tenant).await;
        assert_eq!(state().await, (false, false, false, Value::Null));
        assert_eq!(whole().await, (false, json!("unavailable")));
        // Thay bằng món dùng được ở chỗ mới thì mọi website bán lại; đặt lại món cũ thì không được.
        let other =
            on_sale(&app, "ada", at(simple("Món chung", "MON-C"), tree.root).unwrap()).await;
        ok(&app, "PUT", &slot(&made), parts(&[(first(&other), 1)])).await;
        assert_eq!(state().await, (true, true, false, json!("MON-C")));
        assert_eq!(whole().await, (true, json!("on_sale")));
        let (status, _) =
            send(&app, "ada", "PUT", &slot(&made), "*", parts(&[(first(&part), 1)])).await;
        assert_eq!(status.as_u16(), 422);
        // Dời về thì đặt lại được món cũ.
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.a, 8).await.unwrap();
        write.commit().await.unwrap();
        crate::search::tests::unit_moved(&app, &tenant).await;
        ok(&app, "PUT", &slot(&made), parts(&[(first(&part), 1)])).await;
        assert_eq!(state().await, (true, true, true, json!("MON-A")));
        assert_eq!(whole().await, (true, json!("on_sale")));
    })
    .await
    .unwrap();
}
