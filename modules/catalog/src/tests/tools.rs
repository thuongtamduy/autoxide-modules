//! Tool MCP: cùng kết quả, cùng quyền, cùng mã lỗi với REST.

use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::tool;

use super::*;

/// Gọi `catalog.<name>`; trả (có lỗi, nội dung).
pub(crate) async fn call(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    let answer = client.call_tool(tool(&format!("catalog.{name}"), args)).await.unwrap();
    (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
}

pub(crate) async fn done(client: &McpClient, name: &str, args: Value) -> Value {
    let (error, answer) = call(client, name, args).await;
    assert!(!error, "{name}: {answer}");
    // Danh sách giữ cả phong bì (`data` + `page`); một bản ghi thì chỉ cần phần `data`.
    if answer["data"].is_array() { answer } else { answer["data"].clone() }
}

/// Như [`call`], mà tool nào chờ người duyệt thì chính `who` duyệt ở REST rồi gọi lại đúng lệnh đó. `client`: MCP của `who`.
pub(crate) async fn approved_call(
    app: &TestApp,
    who: &str,
    client: &McpClient,
    name: &str,
    args: Value,
) -> (bool, Value) {
    let (error, answer) = call(client, name, args.clone()).await;
    if answer["code"] != "kernel.approval_pending" {
        return (error, answer);
    }
    let uri = format!("{}/approve", answer["approval"]["url"].as_str().unwrap());
    let given = app.post(&uri).token(who).send().await.unwrap();
    assert!(given.status_code().is_success(), "{name}: {}", given.text());
    call(client, name, args).await
}

#[tokio::test]
async fn tool_lam_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let category = done(&ada, "create_category", json!({"locale": "vi", "name": "Bếp"})).await;
        let brand = done(&ada, "create_brand", json!({"name": "Bếp Mộc"})).await;
        // Trùng tên thì tool đặt được slug khác, như REST.
        for (name, taken) in [("create_category", json!({"locale": "vi", "name": "Bếp"})), ("create_brand", json!({"name": "Bếp Mộc"}))] {
            let (error, problem) = call(&ada, name, taken.clone()).await;
            assert!(error && problem.to_string().contains("slug_taken"), "{name}: {problem}");
            let mut chosen = taken;
            chosen["slug"] = json!("bep-khac");
            assert_eq!(done(&ada, name, chosen).await.to_string().matches("bep-khac").count().min(1), 1);
        }
        let new = json!({"locale": "vi", "name": "Chảo gang", "sku": "CG", "amount_minor": 690_000, "category_ids": [category["id"]], "brand_id": brand["id"]});
        let made = done(&ada, "create_product", new).await;
        let uri = format!("/products/{}", id(&made));
        assert_eq!(ok(&app, "GET", &uri, None).await, made);
        let (error, problem) = call(&ada, "create_product", json!({"locale": "vi", "name": "X", "sku": "cg"})).await;
        assert!(error && problem.to_string().contains("catalog.sku_taken"), "{problem}");
        let version = made["version"].clone();
        let renamed = done(&ada, "update_product", json!({"id": made["id"], "version": version, "locale": "vi", "name": "Chảo", "summary": "Gang đúc"})).await;
        assert_eq!((&renamed["translations"][0]["name"], &renamed["translations"][0]["slug"]), (&json!("Chảo"), &json!("chao-gang")));
        // Phiên bản cũ, thiếu phiên bản, thiếu ngôn ngữ: không ghi gì.
        let price = |version: Value| json!({"id": made["id"], "version": version, "variant_id": made["variants"][0]["id"], "amount_minor": 1});
        for (name, args, code) in [
            ("set_price", price(version), "precondition_failed"),
            ("set_price", price(json!("")), "validation_failed"),
            ("update_product", json!({"id": made["id"], "version": "*", "name": "Y"}), "validation_failed"),
            ("stop_selling", json!({"id": made["id"], "version": "*"}), "catalog.product_not_on_sale"),
        ] {
            let (error, problem) = call(&ada, name, args).await;
            assert!(error && problem.to_string().contains(code), "{name}: {problem}");
        }
        assert_eq!(ok(&app, "GET", &uri, None).await, renamed);
        done(&ada, "set_price", price(json!("*"))).await;
        // Chữ do tool viết mang nhãn AI: tool không mở bán được, người mở (REST); từ đó tool mở lại là việc không đổi gì.
        let open = json!({"id": made["id"], "version": "*"});
        let (error, problem) = call(&ada, "put_on_sale", open.clone()).await;
        assert!(error && problem.to_string().contains("catalog.ai_review_required"), "{problem}");
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let selling = done(&ada, "put_on_sale", open).await;
        assert_eq!(selling["status"], "active");
        let (error, problem) = call(&ada, "delete_product", json!({"id": made["id"], "version": "*"})).await;
        assert!(error && problem.to_string().contains("catalog.was_on_sale"), "{problem}");
        for (name, args) in [("list_products", json!({"q": "chao", "status": "active"})), ("list_categories", json!({"root": true})), ("list_brands", json!({"q": "moc"}))] {
            let expected = if name == "list_products" { 1 } else { 2 };
            assert_eq!(done(&ada, name, args).await["data"].as_array().unwrap().len(), expected, "{name}");
        }

        let seo = |id: &Value| json!({"id": id, "version": "*", "locale": "vi", "meta_title": "Tốt"});
        for (name, record) in [("set_product_seo", &made), ("set_category_seo", &category)] {
            let set = done(&ada, name, seo(&record["id"])).await;
            assert_eq!(set["translations"][0]["seo"]["meta_title"], "Tốt", "{name}");
        }
        assert_eq!(done(&ada, "get_addresses", json!({})).await["websites"][0]["product_prefix"], "/san-pham");

        // Người chỉ đọc: chỉ thấy tool đọc (và tạo file xuất, chỉ cần quyền đọc), gọi thẳng tool ghi cũng bị chặn.
        let bob = app.mcp("bob").await.unwrap();
        let mut names: Vec<String> = bob.list_all_tools().await.unwrap().iter().map(|tool| tool.name.to_string()).filter(|name| name.starts_with("catalog.")).collect();
        names.sort();
        assert_eq!(names, ["catalog.check_product_sale", "catalog.get_addresses", "catalog.get_attribute", "catalog.get_category", "catalog.get_category_at", "catalog.get_category_rules", "catalog.get_category_version", "catalog.get_collection", "catalog.get_product", "catalog.get_product_at", "catalog.get_sale_law", "catalog.get_unit_prices", "catalog.list_attributes", "catalog.list_brands", "catalog.list_bundles", "catalog.list_categories", "catalog.list_category_versions", "catalog.list_collections", "catalog.list_price_history", "catalog.list_price_lists", "catalog.list_price_plans", "catalog.list_product_versions", "catalog.list_products", "catalog.list_rules",
            "catalog.list_sale_issues", "catalog.list_synonyms", "catalog.list_tax_categories", "catalog.list_trashed_products", "catalog.lookup_variants"]);
        let denied = bob.call_tool(tool("catalog.set_price", price(json!("*")))).await;
        assert!(denied.map(|answer| answer.is_error == Some(true)).unwrap_or(true));
        for client in [ada, bob] {
            client.cancel().await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Tool tạo sản phẩm kèm giá cũng đòi `catalog.prices.write`: tool chỉ khai `catalog.write`, service kiểm phần còn lại.
#[tokio::test]
async fn tool_khong_lach_duoc_quyen_gia() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", ADA, &ALL)
            .user("cam", 0xca3, &["catalog.read", "catalog.write"])
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let cam = app.mcp("cam").await.unwrap();
        let (error, problem) =
            call(&cam, "create_product", json!({"locale": "vi", "name": "Áo", "amount_minor": 5}))
                .await;
        assert!(error && problem.to_string().contains("permission_denied"), "{problem}");
        let made = done(&cam, "create_product", json!({"locale": "vi", "name": "Áo"})).await;
        assert_eq!(made["variants"][0]["prices"], json!([]));
        cam.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
