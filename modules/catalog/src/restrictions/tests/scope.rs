//! Lệnh ẩn chỉ áp dụng ở một chi nhánh, và ai được ẩn, gỡ, đọc sổ.

use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::tenancy::{OrgId, root_of};
use autoxide_testkit::{TestDatabase, branch_leak_check};
use uuid::Uuid;

use super::*;
use crate::api::{Catalog, PriceQuery};
use crate::price_plans::tests::World;
use crate::tests::{ALL, Tree, id, ok, problems, simple};

/// Ẩn hàng chung ở chi nhánh A: chỉ website của A và cửa hàng dưới nó thôi hiện, B và website cả khách vẫn bán.
#[tokio::test]
async fn an_o_mot_chi_nhanh() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let made = world.product("Chung").await;
        let uri = format!("/products/{}", id(&made));
        let sites = ["", "&site=b", "&site=a", "&site=a1"];
        let seen = async || {
            let mut all = Vec::new();
            for site in sites {
                let one = page(app, &format!("/products/chung?locale=vi{site}")).await.0;
                let list =
                    page(app, &format!("/products?locale=vi{site}")).await.1.contains("Chung");
                assert_eq!(one == 200, list, "{site}");
                all.push(one);
            }
            all
        };
        assert_eq!(seen().await, [200; 4]);
        // `north` chỉ có quyền ở A, không đọc được nút gốc: ẩn được khỏi website của mình, không ẩn được ở nơi khác.
        let at = |org: OrgId| {
            let mut body = complaint();
            body["org_id"] = json!(org.as_uuid());
            Some(body)
        };
        let path = format!("{uri}/restrictions");
        assert_eq!(code(app, "north", "POST", &path, Some(complaint())).await.0, 404);
        assert_eq!(code(app, "north", "POST", &path, at(tree.b)).await.0, 404);
        assert_eq!(code(app, "north", "POST", &path, at(tree.root)).await.0, 404);
        let done = ok_as(app, "north", "POST", &path, at(tree.a)).await;
        assert_eq!(
            (&done["hidden"], &done["restriction"]["everywhere"]),
            (&json!(false), &json!(false))
        );
        assert_eq!(seen().await, [200, 200, 451, 451]);
        // Nơi bán khác vẫn có giá, A và A1 thì không.
        let catalog = app.api::<dyn Catalog>().unwrap();
        let tenant = app.default_tenant();
        let ids = [id(&made["variants"][0]).parse().unwrap()];
        for (org, sold) in [(tree.root, true), (tree.b, true), (tree.a, false), (tree.a1, false)] {
            let query = PriceQuery::new(org, Currency::VND, &ids);
            assert_eq!(!catalog.list_prices(&tenant, query).await.unwrap().is_empty(), sold);
        }
        assert!(!catalog.variants(&tenant, &ids, None).await.unwrap()[0].restricted);
        // Ngừng rồi mở bán lại được (nơi khác còn bán), A vẫn 451.
        for step in ["stop-selling", "put-on-sale"] {
            ok(app, "POST", &format!("{uri}/{step}"), None).await;
        }
        assert_eq!(seen().await, [200, 200, 451, 451]);
        // Thêm lệnh cho mọi website, rồi gỡ nó: còn lệnh của A.
        let all = restrict(app, &uri, complaint()).await;
        assert_eq!(all["hidden"], true);
        assert_eq!(seen().await, [451; 4]);
        assert_eq!(lift(app, &all).await["hidden"], false);
        assert_eq!(seen().await, [200, 200, 451, 451]);

        // Sổ: A thấy lệnh của mình, không thấy lệnh ở nút gốc; B (chỉ có quyền giá) không thấy gì.
        let own = ok_as(app, "north", "GET", "/restrictions", None).await;
        assert_eq!(own.as_array().unwrap().len(), 1, "{own}");
        let other = format!("/restrictions/{}", id(&all["restriction"]));
        assert_eq!(
            code(app, "north", "GET", &other, None).await,
            (404, "catalog.restriction_not_found".to_owned())
        );
        let body = json!({"lift_reason": "x"});
        assert_eq!(
            code(app, "north", "POST", &format!("{other}/lift"), Some(body.clone())).await.0,
            404
        );
        assert_eq!(code(app, "south", "GET", "/restrictions", None).await.0, 403);
        assert_eq!(
            ok(app, "GET", "/restrictions?active=true", None).await.as_array().unwrap().len(),
            1
        );
        let mine = format!("/restrictions/{}/lift", id(&done["restriction"]));
        ok_as(app, "north", "POST", &mine, Some(body)).await;
        assert_eq!(seen().await, [200; 4]);
    })
    .await
    .unwrap();
}

/// Người ở chi nhánh không dò được hàng nháp của nút trên qua lệnh ẩn, và nơi áp dụng phải là nút của nó hay nút dưới.
#[tokio::test]
async fn khong_do_duoc_hang_nhap() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let draft = ok(app, "POST", "/products", Some(simple("Chưa ra mắt", "NHAP"))).await;
        let mut body = complaint();
        body["org_id"] = json!(tree.a.as_uuid());
        let path = format!("/products/{}/restrictions", id(&draft));
        let missing = format!("/products/{}/restrictions", Uuid::now_v7());
        let (status, answer) = send(app, "north", "POST", &path, "*", Some(body.clone())).await;
        assert_eq!(status.as_u16(), 404, "{answer}");
        assert_eq!(
            send(app, "north", "POST", &missing, "*", Some(body.clone())).await.1["code"],
            answer["code"]
        );
        // Người đọc được nó thì biết vì sao.
        let (status, answer) = send(app, "ada", "POST", &path, "*", Some(body)).await;
        assert_eq!(
            (status.as_u16(), problems(&answer)),
            (422, vec!["org_id:not_below".to_owned()])
        );
        // Hàng của A không ẩn được ở B, ở nút trên, hay ở nút không có.
        let mut own = simple("Của A", "CUA-A");
        own["org_id"] = json!(tree.a.as_uuid());
        let own = crate::tests::on_sale(app, "ada", own).await;
        let path = format!("/products/{}/restrictions", id(&own));
        for org in [tree.b.as_uuid(), tree.root.as_uuid()] {
            let mut body = complaint();
            body["org_id"] = json!(org);
            let (status, answer) = send(app, "ada", "POST", &path, "*", Some(body)).await;
            assert_eq!(
                (status.as_u16(), problems(&answer)),
                (422, vec!["org_id:not_below".to_owned()])
            );
        }
        // Hàng nháp ẩn được ở mọi nơi: chặn nó được mở bán.
        restrict(app, &format!("/products/{}", id(&draft)), complaint()).await;
        let open = format!("/products/{}/put-on-sale", id(&draft));
        assert_eq!(
            code(app, "ada", "POST", &open, None).await,
            (409, "catalog.product_restricted".to_owned())
        );
        let gone = format!("/products/{}", id(&draft));
        assert_eq!(
            code(app, "ada", "DELETE", &gone, None).await,
            (409, "catalog.product_restricted".to_owned())
        );
        assert_eq!(
            page(app, "/products/chua-ra-mat?locale=vi").await.0,
            404,
            "chưa từng công khai thì không nói gì"
        );
    })
    .await
    .unwrap();
}

/// Quyền ẩn, quyền gỡ, quyền đọc tách nhau; agent ẩn được, gỡ thì chờ người duyệt; chi nhánh khác không thấy sổ.
#[tokio::test]
async fn quyen() {
    TestDatabase::run(async |test| {
        let root = root_of(autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::nil()));
        let tree = Tree::planned(root);
        let all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let bot = Principal::new(Uuid::from_u128(0xb07), ALL.map(str::to_owned));
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .user("hide", 1, &["catalog.read", "catalog.restrictions.manage"])
            .user("show", 2, &["catalog.read", "catalog.restrictions.lift"])
            .user("blind", 3, &["catalog.restrictions.manage", "catalog.restrictions.lift"])
            .user(
                "seller",
                4,
                &["catalog.read", "catalog.write", "catalog.publish", "catalog.manage"],
            )
            .principal("bot", bot.with_actor_kind(ActorKind::Agent))
            .member("north", 5, tree.a, &all)
            .member("south", 6, tree.b, &all)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        let mut body = simple("Của A", "A");
        body["org_id"] = json!(tree.a.as_uuid());
        let made = crate::tests::on_sale(&app, "ada", body).await;
        let uri = format!("/products/{}/restrictions", id(&made));
        for (who, expected) in [("seller", 403), ("show", 403), ("blind", 403), ("south", 404)] {
            assert_eq!(code(&app, who, "POST", &uri, Some(complaint())).await.0, expected, "{who}");
        }
        let mut order = complaint();
        order["note"] = json!("ghi chú kín của A");
        let done = ok_as(&app, "hide", "POST", &uri, Some(order)).await;
        let row = format!("/restrictions/{}", id(&done["restriction"]));
        let lift = format!("{row}/lift");
        let why = || Some(json!({"lift_reason": "x"}));
        for (who, expected) in [("hide", 403), ("seller", 403), ("blind", 403), ("south", 404)] {
            assert_eq!(code(&app, who, "POST", &lift, why()).await.0, expected, "{who}");
        }
        for (who, expected) in [
            ("hide", 200),
            ("show", 200),
            ("seller", 403),
            ("blind", 403),
            ("south", 404),
            ("north", 200),
        ] {
            assert_eq!(code(&app, who, "GET", &row, None).await.0, expected, "{who}");
        }
        let leaks = branch_leak_check(
            &app,
            "south",
            "ghi chú kín của A",
            &[("id", id(&done["restriction"]))],
        )
        .await
        .unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        // Agent: phải nêu phiên bản, rồi chờ người duyệt; ẩn thì được ngay.
        let version =
            ok(&app, "GET", &format!("/products/{}", id(&made)), None).await["version"].clone();
        let (status, answer) = send(
            &app,
            "bot",
            "POST",
            &format!("{lift}?version={}", version.as_str().unwrap()),
            "*",
            why(),
        )
        .await;
        assert!(!status.is_success() || status.as_u16() == 202, "{status} {answer}");
        assert_eq!(ok(&app, "GET", &row, None).await["restriction"]["lifted_at"], Value::Null);
        ok_as(&app, "bot", "POST", &uri, Some(complaint())).await;
        ok_as(&app, "show", "POST", &lift, why()).await;
        assert_eq!(
            code(&app, "show", "POST", &lift, why()).await,
            (409, "catalog.restriction_lifted".to_owned())
        );
    })
    .await
    .unwrap();
}

/// Combo có món bị ẩn ở một chi nhánh: module khác hỏi giá ở chi nhánh đó thì không có, nơi khác vẫn bán.
#[tokio::test]
async fn combo_co_mon_bi_an_o_chi_nhanh() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let part = world.product("Món").await;
        let mut bundle = simple("Combo", "COMBO");
        bundle["kind"] = json!("bundle");
        let bundle = ok(app, "POST", "/products", Some(bundle)).await;
        let uri = format!("/products/{}", id(&bundle));
        let slot = format!("{uri}/variants/{}/components", id(&bundle["variants"][0]));
        let parts = json!({"components": [{"variant_id": part["variants"][0]["id"]}]});
        ok(app, "PUT", &slot, Some(parts)).await;
        ok(app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let mut body = complaint();
        body["org_id"] = json!(tree.a.as_uuid());
        restrict(app, &format!("/products/{}", id(&part)), body).await;
        let catalog = app.api::<dyn Catalog>().unwrap();
        let ids = [id(&bundle["variants"][0]).parse().unwrap()];
        for (org, sold) in [(tree.root, true), (tree.b, true), (tree.a, false), (tree.a1, false)] {
            let query = PriceQuery::new(org, Currency::VND, &ids);
            let prices = catalog.list_prices(&app.default_tenant(), query).await.unwrap();
            assert_eq!(!prices.is_empty(), sold);
        }
    })
    .await
    .unwrap();
}

/// 451 chỉ ở website đáng lẽ hiện danh mục đó: danh mục của nhánh khác, hay chưa cho hiện, thì 404 như không có.
#[tokio::test]
async fn danh_muc_cua_nhanh_khac_thi_404() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let add = async |name: &str, more: Value| {
            let mut body = json!({"translations": [{"locale": "vi", "name": name}]});
            body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            id(&ok(app, "POST", "/categories", Some(body)).await)
        };
        let of_a = add("Của A", json!({"org_id": tree.a.as_uuid()})).await;
        let draft = add("Chưa hiện", json!({"visible": false})).await;
        // Địa chỉ cũ của danh mục bị ẩn: 451 ở chính đường danh mục, và không danh mục nào khác nhận được, kể cả khi đang nằm dưới một
        // danh mục chưa hiện.
        let moved = json!({"translations": [{"locale": "vi", "name": "Của A", "slug": "cho-moi"}]});
        ok(app, "PATCH", &format!("/categories/{of_a}"), Some(moved)).await;
        for one in [&of_a, &draft] {
            restrict(app, &format!("/categories/{one}"), complaint()).await;
        }
        for (uri, a, b) in [
            ("/categories/cho-moi?locale=vi".to_owned(), 451, 404),
            ("/categories/cua-a?locale=vi".to_owned(), 451, 404),
            (format!("/products?locale=vi&category={of_a}"), 451, 404),
            (format!("/categories?locale=vi&parent={of_a}"), 451, 404),
            ("/resolve?locale=vi&path=/danh-muc/cua-a".to_owned(), 451, 404),
            ("/categories/chua-hien?locale=vi".to_owned(), 404, 404),
            (format!("/products?locale=vi&category={draft}"), 404, 404),
            ("/resolve?locale=vi&path=/danh-muc/chua-hien".to_owned(), 404, 404),
        ] {
            let seen = (page(app, &format!("{uri}&site=a")).await.0, page(app, &format!("{uri}&site=b")).await.0);
            assert_eq!(seen, (a, b), "{uri}");
        }
        let taken = json!({"parent_id": draft, "translations": [{"locale": "vi", "name": "x", "slug": "cua-a"}]});
        assert_eq!(code(app, "ada", "POST", "/categories", Some(taken)).await, (409, "catalog.address_reserved".to_owned()));
    })
    .await
    .unwrap();
}
