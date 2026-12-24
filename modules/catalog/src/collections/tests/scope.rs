//! Bộ sưu tập theo nút tổ chức, theo khách, và khi tách / gộp khách.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::root_of;
use autoxide_testkit::{branch_leak_check, leak_check, relocation_violations};

use super::*;
use crate::tests::categories::category;
use crate::tests::{ok_as, on_sale, problems, public, send, simple};

#[tokio::test]
async fn moi_nhanh_mot_phan() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let marker = "bi-mat-nhanh-a";
        let shared = on_sale(&app, "ada", simple("Chung", "C")).await;
        let own = on_sale(&app, "north", simple("Của A", "A")).await;
        let theirs = on_sale(&app, "south", simple("Của B", "B")).await;
        let kitchen = category(&app, "Bếp", None).await;
        let brand = ok_as(&app, "south", "POST", "/brands", Some(json!({"name": "Hãng B"}))).await;
        // Thứ của nhánh khác báo y như không có, ở cả sản phẩm lẫn điều kiện.
        let post =
            async |body: Value| send(&app, "north", "POST", "/collections", "*", Some(body)).await;
        for (with, without) in [
            (json!({"product_ids": [theirs["id"]]}), json!({"product_ids": [Uuid::now_v7()]})),
            (
                json!({"rules": {"brand_ids": [brand["id"]]}}),
                json!({"rules": {"brand_ids": [Uuid::now_v7()]}}),
            ),
        ] {
            let (status, answer) = post(named("X", with)).await;
            assert_eq!(status.as_u16(), 422, "{answer}");
            assert_eq!(problems(&answer), problems(&post(named("X", without)).await.1));
        }
        // Dùng được của nút trên dù không đọc được nút trên.
        let body = named(marker, json!({"product_ids": [shared["id"], own["id"]]}));
        let set = ok_as(&app, "north", "POST", "/collections", Some(body)).await;
        assert_eq!(set["org_id"], json!(tree.a.as_uuid()));
        let rules = named("Bếp A", json!({"rules": {"category_ids": [kitchen]}}));
        ok_as(&app, "north", "POST", "/collections", Some(rules)).await;
        // Bộ của nút trên không chứa hàng riêng của một nhánh.
        let (status, _) = send(
            &app,
            "ada",
            "POST",
            "/collections",
            "*",
            Some(named("Y", json!({"product_ids": [own["id"]]}))),
        )
        .await;
        assert_eq!(status.as_u16(), 422);

        assert_eq!(
            branch_leak_check(&app, "south", marker, &[("id", id(&set))]).await.unwrap(),
            Vec::<String>::new()
        );
        for (method, target, body) in [
            ("GET", uri(&set), None),
            ("PATCH", uri(&set), Some(json!({"visible": false}))),
            ("PUT", format!("{}/products", uri(&set)), Some(json!({"product_ids": []}))),
            ("DELETE", uri(&set), None),
        ] {
            let (status, answer) = send(&app, "south", method, &target, "*", body).await;
            assert_eq!(status.as_u16(), 404, "{method} {target}: {answer}");
        }
        let elsewhere = named("Z", json!({"org_id": tree.b.as_uuid()}));
        assert_eq!(post(elsewhere).await.0.as_u16(), 403);

        // Website thấy bộ của nút mình và nút trên; danh sách và trang như nhau.
        for (site, open) in [("a", true), ("a1", true), ("b", false)] {
            let list = public_names(&app, &format!("/collections?locale=vi&site={site}")).await;
            assert_eq!(list.contains(&marker.to_owned()), open, "{site}");
            for path in ["", "/products"] {
                let page = format!("/collections/{marker}{path}?locale=vi&site={site}");
                assert_eq!(public(&app, &page).await.0.is_success(), open, "{page}");
            }
        }
        assert_eq!(inside(&app, marker, "a1").await, ["Chung", "Của A"]);
        // Bộ chung hiện ở B thì chỉ hiện hàng B bán.
        made(&app, "Mọi hàng", json!({"rules": {"price_to_minor": 999_999}})).await;
        assert_eq!(inside(&app, "moi-hang", "b").await, ["Của B", "Chung"]);
        assert_eq!(inside(&app, "moi-hang", "a").await, ["Của A", "Chung"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cach_ly_khach_va_quyen() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "ada", 1, &ALL)
            .user_in("a", "writer", 3, &["catalog.read", "catalog.write", "catalog.publish"])
            .user_in("b", "bea", 2, &ALL)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let marker = "bi-mat-khach-a";
        let set = made(&app, marker, json!({})).await;
        let ids = [("id", id(&set))];
        assert_eq!(leak_check(&app, "bea", marker, &ids).await.unwrap(), Vec::<String>::new());
        for (who, status) in [("bea", 404), ("writer", 403)] {
            for (method, target, body) in [
                ("PATCH", uri(&set), Some(json!({"visible": false}))),
                ("PUT", format!("{}/products", uri(&set)), Some(json!({"product_ids": []}))),
                ("DELETE", uri(&set), None),
            ] {
                let (got, answer) = send(&app, who, method, &target, "*", body).await;
                assert_eq!(got.as_u16(), status, "{who} {method} {target}: {answer}");
            }
        }
        let (status, _) =
            send(&app, "writer", "POST", "/collections", "*", Some(named("X", json!({})))).await;
        assert_eq!(status.as_u16(), 403);
        ok_as(&app, "bea", "POST", "/collections", Some(named(marker, json!({})))).await;
    })
    .await
    .unwrap();
}

/// Bộ theo nút của nó; hàng của nút trên ở lại, bộ giữ chỗ của nó và hiện lại khi gộp về.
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
        let at = |mut body: Value, org: OrgId| {
            body["org_id"] = json!(org.as_uuid());
            body
        };
        let shared = on_sale(&app, "ada", at(simple("Chung", "C"), tree.root)).await;
        let own = on_sale(&app, "ada", at(simple("Của A", "A"), tree.a)).await;
        let body = at(named("Hè", json!({"product_ids": [shared["id"], own["id"]]})), tree.a);
        let set = ok(&app, "POST", "/collections", Some(body)).await;
        let rules = json!({"rules": {"price_to_minor": 999_999}});
        let ruled = ok(&app, "POST", "/collections", Some(at(named("Rẻ", rules), tree.a))).await;
        let stays = made(&app, "Ở lại", json!({"org_id": tree.root.as_uuid()})).await;

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        assert_eq!(ok_as(&app, "north", "GET", &uri(&set), None).await, set);
        assert_eq!(ok_as(&app, "north", "GET", &uri(&ruled), None).await, ruled);
        for (who, gone) in [("ada", &set), ("north", &stays)] {
            assert_eq!(
                send(&app, who, "GET", &uri(gone), "*", None).await.0.as_u16(),
                404,
                "{who}"
            );
        }
        let shown = async |tenant: &str| -> Vec<String> {
            let page = "/api/v1/catalog/public/collections/he/products?locale=vi";
            let page = app.get(page).header("autoxide-tenant", tenant).send().await.unwrap().json();
            let data = page["data"].as_array().cloned().unwrap_or_default();
            data.iter().map(|one| one["name"].as_str().unwrap().to_owned()).collect()
        };
        assert_eq!(shown("acme-a").await, ["Của A"]);
        // Sắp lại được dù trong danh sách còn hàng đã ở lại khách cũ.
        let sorted = json!({"product_ids": [own["id"], shared["id"]]});
        ok_as(&app, "north", "PUT", &format!("{}/products", uri(&set)), Some(sorted)).await;

        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        assert_eq!(shown("acme").await, ["Của A", "Chung"]);
    })
    .await
    .unwrap();
}
