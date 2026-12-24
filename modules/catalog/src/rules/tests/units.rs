//! Quy tắc theo nút của cây tổ chức: nhánh siết hàng của mình, không đụng nhánh khác; quy tắc của cửa hàng chỉ siết thêm.

use super::*;

#[tokio::test]
async fn quy_tac_theo_nhanh() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let shared = category(app, "Dùng chung", None).await;
        let uri = format!("/categories/{shared}/rule-groups");
        // `north` xếp danh mục chung vào nhóm cho riêng nhánh A; không xếp được cho nút gốc hay cho B.
        let groups = |org: Uuid| Some(json!({"groups": ["label-other"], "org_id": org}));
        let mine = code(app, "north", "PUT", &uri, groups(tree.a.as_uuid())).await;
        assert_eq!(mine, refusal(200, ""));
        for org in [tree.root, tree.b] {
            let answer = code(app, "north", "PUT", &uri, groups(org.as_uuid())).await;
            assert!(matches!(answer.0, 403 | 404), "{answer:?}");
        }
        let mut found = Vec::new();
        for (name, org) in [("A", tree.a), ("A1", tree.a1), ("B", tree.b), ("G", tree.root)] {
            let mut body = simple(name, name);
            body["category_ids"] = json!([shared]);
            body["org_id"] = json!(org.as_uuid());
            let made = ok(app, "POST", "/products", Some(body)).await;
            let lacking = lacks(&world.readiness(&made).await["missing"]);
            found.push((name, lacking.contains(&"category_ids:label_group".to_owned())));
        }
        assert_eq!(found, [("A", false), ("A1", false), ("B", true), ("G", true)]);
        // Quy tắc của B không áp cho A, và A không thấy, không xoá được nó.
        let ban = json!({"kind": "ban", "reason": "Chỉ của B", "org_id": tree.b.as_uuid()});
        let ban = ok_as(app, "south", "POST", "/rules", Some(ban)).await;
        let list = ok_as(app, "north", "GET", "/rules", None).await;
        assert_eq!(list, json!([]));
        let gone = code(app, "north", "DELETE", &format!("/rules/{}", id(&ban)), None).await;
        assert_eq!(gone, refusal(404, "catalog.rule_not_found"));
        let seen = ok_as(
            app,
            "north",
            "GET",
            &format!("/categories/{shared}/rules?org_id={}", tree.a.as_uuid()),
            None,
        )
        .await;
        assert_eq!((&seen["rules"], seen["groups"].as_array().unwrap().len()), (&json!([]), 1));
    })
    .await
    .unwrap();
}

/// Hai quy tắc về cùng một thứ: chặt hơn thắng, dù của ai đặt sau; quy tắc có ngày thì chỉ áp trong khoảng đó.
#[tokio::test]
async fn chi_siet_them() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        for body in [
            json!({"kind": "min_age", "years": 16, "reason": "a"}),
            json!({"kind": "min_age", "years": 12, "reason": "b", "category_id": other}),
            json!({"kind": "max_per_order", "quantity": 3, "reason": "c"}),
            json!({"kind": "max_per_order", "quantity": 9, "reason": "d"}),
            json!({"kind": "min_age", "years": 60, "reason": "e", "effective_from": "2027-03-01"}),
            json!({"kind": "ban", "reason": "f", "effective_from": "2026-01-01", "effective_to": "2027-01-31"}),
        ] {
            world.rule(body).await;
        }
        world.selling("Hộp", &[&other]).await;
        let page = async || crate::tests::public(app, "/products/hop?locale=vi").await.1;
        let conditions = page().await["data"]["conditions"].clone();
        assert_eq!((&conditions["min_age"], &conditions["max_per_order"]), (&json!(16), &json!(3)));
        world.go(morning(1, 3));
        assert_eq!(page().await["data"]["conditions"]["min_age"], 60);
        for (body, field) in [
            (json!({"kind": "min_age", "reason": "x"}), "years:required"),
            (json!({"kind": "min_age", "years": 0, "reason": "x"}), "years:range"),
            (json!({"kind": "ban", "reason": " "}), "reason:length"),
            (json!({"kind": "statement", "statement": {"en": "Hot"}, "reason": "x"}), "statement:required"),
            (json!({"kind": "attribute", "attribute": "Sai Mã", "reason": "x"}), "attribute:format"),
            (
                json!({"kind": "ban", "reason": "x", "effective_from": "2027-05-02", "effective_to": "2027-05-01"}),
                "effective_to:range",
            ),
            (json!({"kind": "ban", "reason": "x", "category_id": Uuid::now_v7()}), "category_id:not_found"),
        ] {
            let answer = refused(app, "POST", "/rules", Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [field]);
        }
    })
    .await
    .unwrap();
}
