//! Ai đặt được giá ở đâu; cách ly nhánh, cách ly khách.

use autoxide_testkit::{branch_leak_check, cursor_leak_check, leak_check};

use super::*;

/// Cửa hàng đặt được giá của mình cho hàng chung; không đặt, không dừng được giá của nơi khác, không đổi được giá niêm yết.
#[tokio::test]
async fn chi_dat_gia_cho_nut_cua_minh() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let pan = world.product("Chảo").await;
        let set = |org: Option<Uuid>| {
            json!({"org_id": org, "items": [{"variant_id": variant(&pan), "amount_minor": 90_000}]})
        };
        let mut plans = Vec::new();
        // (người, nút đặt được, nút không đặt được)
        for (who, own, others) in [
            ("store", tree.a1, vec![tree.a, tree.b, tree.root]),
            ("south", tree.b, vec![tree.a, tree.a1, tree.root]),
            ("north", tree.a, vec![tree.b, tree.root]),
        ] {
            for other in others {
                let body = Some(set(Some(other.as_uuid())));
                let (status, answer) = send(app, who, "POST", "/price-changes", "*", body).await;
                assert_eq!((status.as_u16(), &answer["code"]), (403, &json!("org_out_of_scope")), "{who}: {answer}");
            }
            // Không nêu nút là giá niêm yết của hàng chung: ở nút gốc, họ không thấy hàng đó.
            let (status, answer) = send(app, who, "POST", "/price-changes", "*", Some(set(None))).await;
            assert_eq!(status.as_u16(), 422, "{who}: {answer}");
            let price = format!("/products/{}/variants/{}/price", id(&pan), variant(&pan));
            let (status, _) = send(app, who, "PUT", &price, "*", Some(json!({"amount_minor": 1}))).await;
            assert_eq!(status.as_u16(), 404, "{who}");
            let made = ok_as(app, who, "POST", "/price-changes", Some(set(Some(own.as_uuid())))).await;
            plans.push(made["changes"][0]["plan"]["id"].clone());
        }
        for (site, amount) in [(Some("a1"), 90_000), (Some("b"), 90_000), (None, 100_000)] {
            assert_eq!(world.pays(&pan, site).await.amount, amount);
        }
        // Dừng giá của nơi khác: nơi không thấy là 404, gửi kèm giá của mình cũng không dừng gì. `bob` thấy mà không có quyền: 403.
        for (who, ids, status) in [
            ("south", json!([plans[1], plans[0]]), 404),
            ("store", json!([plans[2]]), 404),
            ("bob", json!([plans[0]]), 403),
        ] {
            let (found, answer) = send(app, who, "POST", "/price-plans/stop", "*", Some(json!({"ids": ids}))).await;
            assert_eq!(found.as_u16(), status, "{who}: {answer}");
        }
        assert_eq!(world.pays(&pan, Some("b")).await.amount, 90_000);
        // Danh sách, sổ lịch sử theo phạm vi; giá tại nút khác không xem được.
        for (who, seen) in [("store", 1), ("south", 1), ("north", 2), ("bob", 3)] {
            for uri in ["/price-plans", "/price-history?price_list_id=", "/price-history"] {
                let uri = uri.trim_end_matches("?price_list_id=");
                let rows = ok_as(app, who, "GET", uri, None).await;
                let list_line = usize::from(who == "bob" && uri == "/price-history");
                assert_eq!(rows.as_array().unwrap().len(), seen + list_line, "{who} {uri}");
            }
        }
        let uri = format!("/unit-prices?product_id={}&org_id={}", id(&pan), tree.a1.as_uuid());
        assert_eq!(send(app, "south", "GET", &uri, "*", None).await.0.as_u16(), 403);
        assert_eq!(ok_as(app, "store", "GET", &uri, None).await["variants"][0]["amount_minor"], 90_000);
        // Nhánh trên quyết được giá của cửa hàng dưới nó.
        ok_as(app, "north", "POST", "/price-plans/stop", Some(json!({"ids": [plans[0]]}))).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn moi_lenh_ghi_can_quyen_gia() {
    TestDatabase::run(async |test| {
        test.clock().set(at(8, 0));
        let other: Vec<&str> = ALL.iter().copied().filter(|one| *one != "catalog.prices.write").collect();
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .user("cam", 0xca3, &other)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let pan = on_sale(&app, "ada", simple("Chảo", "CHAO")).await;
        let list = ok(&app, "POST", "/price-lists", Some(json!({"name": "Sỉ"}))).await;
        let list_uri = format!("/price-lists/{}", id(&list));
        let change = json!({"ends_at": at(9, 0), "items": [{"variant_id": variant(&pan), "amount_minor": 1}]});
        let plan = ok(&app, "POST", "/price-changes", Some(change.clone())).await;
        let plan = &plan["changes"][0]["plan"]["id"];
        for (method, uri, body) in [
            ("POST", "/price-changes", Some(change)),
            ("POST", "/price-plans/stop", Some(json!({"ids": [plan]}))),
            ("POST", "/price-lists", Some(json!({"name": "X"}))),
            ("PATCH", &list_uri, Some(json!({"active": false}))),
            ("DELETE", &list_uri, None),
        ] {
            let (status, answer) = send(&app, "cam", method, uri, "*", body).await;
            assert_eq!((status.as_u16(), &answer["code"]), (403, &json!("permission_denied")), "{method} {uri}");
        }
        for uri in ["/price-plans", "/price-history", "/price-lists"] {
            ok_as(&app, "cam", "GET", uri, None).await;
            let anonymous = app.get(&format!("/api/v1/catalog{uri}")).send().await.unwrap();
            assert_eq!(anonymous.status_code().as_u16(), 401, "{uri}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cach_ly_nhanh_va_khach() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let marker = "bang-gia-cua-a";
        let list =
            ok_as(&world.app, "north", "POST", "/price-lists", Some(json!({"name": marker}))).await;
        let leaks =
            branch_leak_check(&world.app, "south", marker, &[("id", id(&list))]).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        let uri = format!("/price-lists/{}", id(&list));
        let (status, _) =
            send(&world.app, "south", "PATCH", &uri, "*", Some(json!({"active": false}))).await;
        assert_eq!(status.as_u16(), 404);
    })
    .await
    .unwrap();
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "ada", 1, &ALL)
            .user_in("b", "bea", 2, &ALL)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let marker = "bi-mat-cua-a";
        let pan = on_sale(&app, "ada", simple(marker, "BM")).await;
        let mut lists = Vec::new();
        for _ in 0..2 {
            lists.push(ok(&app, "POST", "/price-lists", Some(json!({"name": marker}))).await);
        }
        let end = Timestamp::now() + autoxide_kernel::time::Duration::from_hours(1);
        let change = |variant: Uuid, list: Option<&Value>| {
            json!({"ends_at": end, "price_list_id": list.map(|list| &list["id"]), "items": [{"variant_id": variant, "amount_minor": 7}]})
        };
        let plan = ok(&app, "POST", "/price-changes", Some(change(variant(&pan), None))).await;
        let plan = plan["changes"][0]["plan"]["id"].clone();
        let own = on_sale(&app, "bea", simple("Của b", "B")).await;
        for (uri, body, code) in [
            ("/price-changes", change(variant(&pan), None), 422),
            ("/price-changes", change(variant(&own), Some(&lists[0])), 422),
            ("/price-plans/stop", json!({"ids": [plan]}), 404),
        ] {
            let (status, answer) = send(&app, "bea", "POST", uri, "*", Some(body)).await;
            assert_eq!(status.as_u16(), code, "{uri}: {answer}");
        }
        let ids = [("id", id(&lists[0])), ("product_id", id(&pan)), ("variant_id", variant(&pan).to_string())];
        for marker in [marker, plan.as_str().unwrap()] {
            assert_eq!(leak_check(&app, "bea", marker, &ids).await.unwrap(), Vec::<String>::new());
        }
        let (leaks, tried) = cursor_leak_check(&app, "ada", "bea", marker, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        assert!(tried >= 1);
        for uri in ["/price-plans", "/price-lists"] {
            assert_eq!(ok_as(&app, "bea", "GET", uri, None).await, json!([]));
        }
    })
    .await
    .unwrap();
}
