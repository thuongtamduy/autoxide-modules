//! Agent không tự khai điều một người phải chịu trách nhiệm, và không đưa được hàng ra khỏi quy tắc.

use super::*;

#[tokio::test]
async fn agent_khong_khai_thay_nguoi() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let person = refusal(403, "catalog.person_required");
        let toys = world.grouped("Đồ chơi", &["label-24"]).await;
        let puzzles = category(app, "Xếp hình", Some(&toys)).await;
        let plain = category(app, "Quà tặng", None).await;
        let groups = |codes: Value| Some(json!({"groups": codes}));
        let target = format!("/categories/{toys}/rule-groups");
        for who in ["bot", "key"] {
            assert_eq!(code(app, who, "PUT", &target, groups(json!([]))).await, person, "{who}");
        }
        let ban = json!({"kind": "ban", "reason": "Thu hồi", "category_id": toys});
        assert_eq!(code(app, "bot", "POST", "/rules", Some(ban.clone())).await, person);
        let rule = world.rule(ban).await;
        let uri = format!("/rules/{}", id(&rule));
        assert_eq!(code(app, "bot", "DELETE", &uri, None).await, person);

        // Chuyển danh mục ra khỏi nhánh có quy tắc, hay xoá nó, là bỏ quy tắc cho mọi hàng bên trong.
        let out = Some(json!({"parent_id": null}));
        let moving = format!("/categories/{puzzles}/move");
        assert_eq!(code(app, "bot", "POST", &moving, out.clone()).await, person);
        // Agent xoá danh mục thì phải chờ người duyệt; API key của người thì service từ chối như trước.
        let gone = format!("/categories/{puzzles}");
        let approval = refusal(428, "kernel.approval_version_required");
        assert_eq!(code(app, "bot", "DELETE", &gone, None).await, approval);
        assert_eq!(code(app, "key", "DELETE", &gone, None).await, person);
        let whole = format!("/categories/{toys}");
        let has_rules = refusal(409, "catalog.category_has_rules");
        ok(app, "POST", &moving, out).await;
        assert_eq!(code(app, "ada", "DELETE", &whole, None).await, has_rules);

        // Đổi danh mục, đổi loại của hàng do người tạo: agent không làm được; đưa hàng VÀO quy tắc thì được.
        let made = world.draft("Rô-bốt", &[&toys]).await;
        let product = format!("/products/{}", id(&made));
        for change in [json!({"category_ids": [plain]}), json!({"kind": "service"})] {
            for who in ["bot", "key"] {
                assert_eq!(code(app, who, "PATCH", &product, Some(change.clone())).await, person);
            }
        }
        // API key loại người nhập giấy tờ thì vẫn là nháp, và nhập file cũng không đưa hàng ra khỏi quy tắc được.
        let paper = json!({"kind": "giay", "number": "1", "issuer": "x"});
        let paper = ok_as(app, "key", "POST", "/documents", Some(paper)).await;
        assert_eq!(paper["confirmed_at"], Value::Null);
        for who in ["bot", "key"] {
            let import = crate::transfers::tests::import(
                app,
                who,
                "catalog.products",
                "sku,kind\nro-bot,service\n",
                false,
            );
            let (_, errors) = import.await;
            assert_eq!(errors.len(), 1, "{who}: {errors:?}");
            assert!(errors[0].2.contains("person_required"), "{errors:?}");
        }
        let both = Some(json!({"category_ids": [toys, plain]}));
        assert_eq!(code(app, "bot", "PATCH", &product, both).await, refusal(200, ""));
        // Hàng chưa xếp nhóm mà agent đưa vào danh mục có nhóm: thôi bị đòi xếp nhóm, không phải là trốn.
        let loose = world.draft("Bóng", &[]).await;
        let loose = format!("/products/{}", id(&loose));
        let into = Some(json!({"category_ids": [toys]}));
        assert_eq!(code(app, "bot", "PATCH", &loose, into).await, refusal(200, ""));
        // Bản nháp của chính agent thì nó sắp xếp thoải mái.
        let mut body = simple("Của máy", "MAY");
        body["category_ids"] = json!([toys]);
        let own = ok_as(app, "bot", "POST", "/products", Some(body)).await;
        let own = format!("/products/{}", id(&own));
        let free = Some(json!({"category_ids": [], "kind": "digital"}));
        assert_eq!(code(app, "bot", "PATCH", &own, free).await, refusal(200, ""));
    })
    .await
    .unwrap();
}

/// Tool MCP là agent dù khoá của người: chỉ xem, tạo thuộc tính, nhập giấy tờ nháp.
#[tokio::test]
async fn tool_mcp_chi_chuan_bi() {
    TestDatabase::run(async |test| {
        use crate::tests::tools::{call, done};
        let world = World::new(test).await;
        let toys = world.grouped("Đồ chơi", &["label-24"]).await;
        let ada = world.app.mcp("ada").await.unwrap();
        let law = done(&ada, "get_sale_law", json!({})).await;
        assert_eq!(law["enabled"], true);
        assert!(law["groups"].as_array().unwrap().len() >= 70);
        let rules = done(&ada, "get_category_rules", json!({"category_id": toys})).await;
        assert_eq!(rules["groups"][0]["group"], "label-24");
        let more = json!({"groups": ["label-65"]});
        let created = done(&ada, "prepare_rule_attributes", more.clone()).await;
        assert!(created["created"].as_array().unwrap().contains(&json!("co-mu")), "{created}");
        assert_eq!(done(&ada, "prepare_rule_attributes", more).await["created"], json!([]));
        let made = world.draft("Rô-bốt", &[&toys]).await;
        let draft = json!({"kind": "chung-nhan-rieng", "number": "1", "issuer": "Nơi cấp", "product_ids": [id(&made)]});
        let document = done(&ada, "draft_product_document", draft).await;
        assert_eq!(document["confirmed_at"], Value::Null, "chờ một người xác nhận");
        let listed = done(&ada, "list_product_documents", json!({"confirmed": false})).await;
        assert_eq!(listed["data"][0]["id"], document["id"]);
        assert_eq!(done(&ada, "list_sale_issues", json!({})).await["data"], json!([]));
        // Mở bán qua tool cũng qua đúng điều kiện đó.
        let open = json!({"id": id(&made), "version": "*"});
        let (error, problem) = call(&ada, "put_on_sale", open).await;
        assert!(error && problem.to_string().contains("attributes.canh-bao"), "{problem}");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
