//! Tool MCP: cùng kết quả với REST, cùng quyền, danh sách có `pagination`, không có tool cho phần của người mua và file.

use autoxide_testkit::tool;

use super::*;

#[tokio::test]
async fn mcp_giong_rest() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("boss", 1, &ALL).user("reader", 2, &["customers.read"]).build().await.unwrap();
        let client = app.mcp("boss").await.unwrap();
        let run = async |name: &str, args: Value| -> Value {
            let answer = client.call_tool(tool(&format!("customers.{name}"), args)).await.unwrap();
            assert_ne!(answer.is_error, Some(true), "{name}: {answer:?}");
            let content = answer.structured_content.unwrap();
            // Danh sách giữ `pagination` bên cạnh `data`, như REST.
            if content["pagination"].is_null() { content["data"].clone() } else { content }
        };
        let ada = run("create_customer", json!({"name": "Ada", "email": "ada@example.com"})).await;
        let id = text(&ada["id"]);
        let uri = format!("/{id}");
        assert_eq!(ada, ok(&app, "GET", &uri, "boss", None).await);
        let changed = run("update_customer", json!({"id": id, "version": ada["version"], "phone": "0912345678"})).await;
        assert_eq!(changed["phone"], "+84912345678");
        let stale = tool("customers.update_customer", json!({"id": id, "version": ada["version"], "name": "X"}));
        let stale = client.call_tool(stale).await.unwrap();
        assert!(serde_json::to_string(&stale).unwrap().contains("precondition_failed"));
        for (name, args) in [("list_customers", json!({"limit": 1})), ("search_customers", json!({"q": "ada"}))] {
            let page = run(name, args).await;
            assert_eq!(page["data"][0]["id"], json!(id), "{name}");
            assert!(page["pagination"]["limit"].is_number(), "{name}");
        }
        let place = json!({"customer_id": id, "recipient_name": "Ada", "province_code": "01", "commune_code": "00004", "line": "1"});
        let place = run("create_address", place).await;
        let place = run("update_address", json!({"customer_id": id, "id": place["id"], "version": place["version"], "line": "2",
            "province_code": "01", "commune_code": "00004"})).await;
        assert_eq!(run("list_addresses", json!({ "customer_id": id })).await["data"], json!([place]));
        assert_eq!(run("get_address", json!({"customer_id": id, "id": place["id"]})).await, place);
        run("delete_address", json!({"customer_id": id, "id": place["id"], "version": "*"})).await;
        let note = run("create_note", json!({"customer_id": id, "body": "x"})).await;
        let note = run("update_note", json!({"customer_id": id, "id": note["id"], "version": note["version"], "body": "y"})).await;
        assert_eq!(run("list_notes", json!({ "customer_id": id })).await["data"], json!([note]));
        run("delete_note", json!({"customer_id": id, "id": note["id"], "version": "*"})).await;
        for (kind, list) in [("group", "list_groups"), ("label", "list_labels")] {
            let made = run(&format!("create_{kind}"), json!({"name": "A"})).await;
            let made = run(&format!("update_{kind}"), json!({"id": made["id"], "version": made["version"], "name": "B"})).await;
            assert_eq!(run(&format!("get_{kind}"), json!({ "id": made["id"] })).await, made);
            assert_eq!(run(list, json!({})).await["data"], json!([made]));
            let members = format!("change_{kind}_members");
            let done = run(&members, json!({"id": made["id"], "add": [id]})).await;
            assert_eq!(done, json!({"added": 1, "removed": 0}));
            run(&members, json!({"id": made["id"], "remove": [id]})).await;
            run(&format!("delete_{kind}"), json!({"id": made["id"], "version": "*"})).await;
        }
        let other = customer(&app, "boss", json!({"name": "Ada 2"})).await;
        assert_eq!(run("list_duplicates", json!({ "customer_id": id })).await["data"], json!([]));
        let merged = json!({"id": id, "version": "*", "source_id": other, "source_version": "*"});
        assert_eq!(run("merge_customers", merged).await["id"], json!(id));
        run("delete_customer", json!({"id": id, "version": "*"})).await;
        assert_eq!(ok(&app, "GET", "", "boss", None).await, json!([]));

        let names: Vec<String> = client.list_all_tools().await.unwrap().iter().map(|tool| tool.name.to_string()).collect();
        let own = names.iter().filter(|name| name.starts_with("customers."));
        assert!(own.clone().count() == 29, "{names:?}");
        assert!(own.clone().all(|name| !name.contains("my") && !name.contains("import") && !name.contains("export")));
        client.cancel().await.unwrap();
        // Người chỉ đọc không thấy tool ghi.
        let client = app.mcp("reader").await.unwrap();
        let refused = client.call_tool(tool("customers.create_customer", json!({"name": "X"}))).await;
        assert!(refused.map_or(true, |answer| answer.is_error == Some(true)));
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
