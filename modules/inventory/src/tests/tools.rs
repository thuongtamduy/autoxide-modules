//! Tool MCP: đủ mọi việc của REST, cùng kết quả, cùng quyền, cùng mã lỗi.

use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::tool;

use super::*;

/// Gọi `inventory.<name>`; trả (có lỗi, nội dung).
async fn ask(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    let answer = client.call_tool(tool(&format!("inventory.{name}"), args)).await.unwrap();
    (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
}

async fn done(client: &McpClient, name: &str, args: Value) -> Value {
    let (error, answer) = ask(client, name, args).await;
    assert!(!error, "{name}: {answer}");
    if answer["data"].is_array() { answer } else { answer["data"].clone() }
}

/// Mọi endpoint của module trừ endpoint công khai có tool cùng tên; người chỉ đọc chỉ thấy tool đọc.
#[tokio::test]
async fn du_tool_cho_moi_endpoint() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let document = serde_json::to_value(app.openapi()).unwrap();
        let mut expected: Vec<String> = Vec::new();
        for path in document["paths"].as_object().unwrap().values() {
            for operation in path.as_object().unwrap().values() {
                let Some(name) = operation["operationId"].as_str() else { continue };
                if let Some(name) =
                    name.strip_prefix("inventory_").filter(|name| !name.contains("public"))
                {
                    expected.push(format!("inventory.{name}"));
                }
            }
        }
        expected.sort();
        assert!(expected.len() >= 32, "{expected:?}");
        let names = async |who: &str| {
            let client = app.mcp(who).await.unwrap();
            let tools = client.list_all_tools().await.unwrap();
            let mut names: Vec<String> = tools
                .iter()
                .map(|tool| tool.name.to_string())
                .filter(|name| name.starts_with("inventory."))
                .collect();
            names.sort();
            client.cancel().await.unwrap();
            names
        };
        assert_eq!(names("ada").await, expected);
        let reading = names("bob").await;
        assert!(
            reading.iter().all(|name| name.contains(".get_") || name.contains(".list_")),
            "{reading:?}"
        );
        assert_eq!(reading.len(), 14, "{reading:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_lam_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let root = root(&app).as_uuid();
        let house = done(&ada, "create_warehouse", json!({"code": "k1", "name": "Kho", "org_id": root})).await;
        assert_eq!(ok(&app, "ada", "GET", &format!("/warehouses/{}", id(&house)), None).await, house);
        let change = |version: &Value| json!({"id": house["id"], "version": version, "code": "K1", "name": "Kho Một", "active": true, "priority": 1, "serves": "everyone", "allow_backorder": false});
        let after = done(&ada, "update_warehouse", change(&house["version"])).await;
        for (version, code) in [(house["version"].clone(), "precondition_failed"), (json!(""), "validation_failed")] {
            let (error, problem) = ask(&ada, "update_warehouse", change(&version)).await;
            assert!(error && problem.to_string().contains(code), "{problem}");
        }
        assert_eq!(done(&ada, "get_warehouse", json!({"id": house["id"]})).await, after);
        let other = done(&ada, "create_warehouse", json!({"code": "k2", "name": "Hai", "org_id": root})).await;
        assert_eq!(done(&ada, "list_transfer_destinations", json!({"from_warehouse_id": house["id"]})).await["data"], json!([other]));

        let milk = milk(&app, "SUA").await;
        done(&ada, "post_movement", lot_receipt(&id(&house), &milk, 10, "L1", "2099-01-01")).await;
        let slot = json!({"warehouse_id": house["id"], "variant_id": milk});
        let row = done(&ada, "get_stock", slot.clone()).await;
        let mut set = slot.clone();
        (set["version"], set["low_threshold"]) = (row["version"].clone(), json!(50));
        assert_eq!(done(&ada, "set_stock_settings", set).await["level"], "low_stock");
        assert_eq!(done(&ada, "list_stock", json!({"level": "low_stock"})).await["data"][0]["on_hand"], 10);
        assert_eq!(done(&ada, "list_lots", json!({"in_stock": true})).await["data"][0]["code"], "L1");
        // Người gọi qua MCP được ghi là `agent` trên sổ.
        assert_eq!(done(&ada, "list_ledger", json!({"kind": "receipt"})).await["data"][0]["created_by_kind"], "agent");
        let can = done(&ada, "get_availability", json!({"variant_ids": [milk]})).await;
        assert_eq!(can["variants"][0]["available"], 10);

        let lines = json!([{"variant_id": milk, "quantity": 2}]);
        let held = done(&ada, "create_hold", json!({"key": "m1", "org_id": root, "lines": lines})).await;
        done(&ada, "keep_hold", json!({"id": held["id"], "until": "2099-01-01T00:00:00Z"})).await;
        assert_eq!(done(&ada, "get_hold", json!({"id": held["id"]})).await["until"], "2099-01-01T00:00:00Z");
        done(&ada, "commit_hold", json!({"id": held["id"]})).await;
        done(&ada, "return_hold", json!({"id": held["id"], "key": "r1", "lines": lines})).await;
        let held = done(&ada, "create_hold", json!({"key": "m2", "org_id": root, "lines": lines})).await;
        done(&ada, "release_hold", json!({"id": held["id"]})).await;
        let statuses: Vec<Value> = done(&ada, "list_holds", json!({})).await["data"].as_array().unwrap().iter().map(|one| one["status"].clone()).collect();
        assert_eq!(statuses, ["released", "committed"]);

        let sending = json!({"from_warehouse_id": house["id"], "to_warehouse_id": other["id"], "lines": lines});
        let sent = done(&ada, "send_transfer", sending.clone()).await;
        done(&ada, "receive_transfer", json!({"id": sent["id"], "version": sent["version"], "lines": [{"line_id": sent["lines"][0]["id"], "received": 1}]})).await;
        let sent = done(&ada, "send_transfer", sending).await;
        done(&ada, "cancel_transfer", json!({"id": sent["id"], "version": "*"})).await;
        assert_eq!(done(&ada, "get_transfer", json!({"id": sent["id"]})).await["status"], "cancelled");
        assert_eq!(done(&ada, "list_transfers", json!({"status": "received"})).await["data"].as_array().unwrap().len(), 1);

        let count = done(&ada, "start_count", json!({"warehouse_id": house["id"]})).await;
        let line = json!([{"variant_id": milk, "lot": {"code": "L1"}, "counted": 9}]);
        let count = done(&ada, "set_count_lines", json!({"id": count["id"], "version": count["version"], "lines": line})).await;
        assert_eq!(done(&ada, "list_count_lines", json!({"id": count["id"]})).await["data"][0]["difference"], 1);
        done(&ada, "post_count", json!({"id": count["id"], "version": count["version"]})).await;
        let count = done(&ada, "start_count", json!({"warehouse_id": house["id"]})).await;
        done(&ada, "cancel_count", json!({"id": count["id"], "version": "*"})).await;
        assert_eq!(done(&ada, "get_count", json!({"id": count["id"]})).await["status"], "cancelled");
        assert_eq!(done(&ada, "list_counts", json!({"status": "posted"})).await["data"].as_array().unwrap().len(), 1);
        assert_eq!(numbers(&app, &id(&house), &milk).await, (9, 0, 9));
        let third = done(&ada, "create_warehouse", json!({"code": "k3", "name": "Ba", "org_id": root})).await;
        done(&ada, "delete_warehouse", json!({"id": third["id"], "version": third["version"]})).await;
        assert_eq!(done(&ada, "list_warehouses", json!({"limit": 1})).await["data"][0]["code"], "K1");

        // Thủ kho gọi được `post_movement` nhưng không điều chỉnh được qua nó.
        let kim = app.mcp("kim").await.unwrap();
        let (error, problem) = ask(&kim, "post_movement", adjustment(&id(&house), &milk, -1)).await;
        assert!(error && problem.to_string().contains("permission_denied"), "{problem}");
        for client in [ada, kim] {
            client.cancel().await.unwrap();
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}
