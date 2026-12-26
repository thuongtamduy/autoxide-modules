//! Tool MCP: đủ mọi việc của nhân viên, cùng kết quả với REST, lệnh ghi quan trọng gọi lại không làm hai lần.

use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::tool;

use super::*;

async fn ask(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    let answer = client.call_tool(tool(&format!("orders.{name}"), args)).await.unwrap();
    (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
}

async fn done(client: &McpClient, name: &str, args: Value) -> Value {
    let (error, answer) = ask(client, name, args).await;
    assert!(!error, "{name}: {answer}");
    if answer["data"].is_array() { answer } else { answer["data"].clone() }
}

/// Endpoint của nhân viên nào cũng có tool cùng tên, trừ xuất file; endpoint của người mua thì không có tool nào.
#[tokio::test]
async fn du_tool_cho_moi_viec_cua_nhan_vien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let document = serde_json::to_value(store.openapi()).unwrap();
        let buyer = ["/me", "/guest", "/cart", "/checkout", "/export"];
        let mut expected = Vec::new();
        for (path, item) in document["paths"].as_object().unwrap() {
            let Some(own) = path.strip_prefix("/api/v1/orders") else { continue };
            if buyer.iter().any(|part| own.starts_with(part)) {
                continue;
            }
            for operation in item.as_object().unwrap().values() {
                let Some(name) = operation["operationId"].as_str() else { continue };
                expected.push(name.replacen("orders_", "orders.", 1));
            }
        }
        expected.sort();
        let client = store.mcp("boss").await.unwrap();
        let tools = client.list_all_tools().await.unwrap();
        let mut names: Vec<String> = tools
            .iter()
            .map(|tool| tool.name.to_string())
            .filter(|name| name.starts_with("orders."))
            .collect();
        names.sort();
        client.cancel().await.unwrap();
        assert_eq!(names, expected);
        assert!(names.len() >= 30, "{names:?}");
        let client = store.mcp("lan").await.unwrap();
        let tools = client.list_all_tools().await.unwrap();
        assert!(!tools.iter().any(|tool| tool.name.starts_with("orders.")));
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_lam_nhu_rest() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let client = store.mcp("boss").await.unwrap();
        let body = json!({"key": "t1", "org_id": root(&store).as_uuid(), "name": "Ada Example", "phone": "0912345678", "lines": [{"variant_id": pan, "quantity": 2}],
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": store.delivery, "payment_method": "cod"});
        let made = done(&client, "create_order", body.clone()).await;
        assert_eq!(done(&client, "create_order", body.clone()).await["id"], made["id"]);
        assert_eq!(ok(&store, "boss", "POST", "/orders", Some(body)).await["id"], made["id"]);
        let order = json!({"id": made["id"]});
        assert_eq!(done(&client, "get_order", order.clone()).await, store.seen(&made).await);
        let page = done(&client, "list_orders", json!({"status": "pending", "limit": 1})).await;
        assert_eq!((&page["data"][0]["id"], page["pagination"].is_object()), (&made["id"], true));
        let less = json!({"id": made["id"], "version": made["version"], "discount": {"amount_minor": 6_000, "label": "Bớt"}});
        let after = done(&client, "lower_order_price", less.clone()).await;
        assert_eq!(minor(&after, "total_minor"), 240_000);
        let (error, answer) = ask(&client, "lower_order_price", less).await;
        assert!(error, "{answer}");
        let (error, _) = ask(&client, "update_order", json!({"id": made["id"], "version": " ", "staff_note": "x"})).await;
        assert!(error, "`version` rỗng là lỗi, không phải là `*`");
        done(&client, "update_order", json!({"id": made["id"], "version": "*", "staff_note": "x"})).await;
        for name in ["confirm_order", "prepare_order", "ship_order", "deliver_order"] {
            done(&client, name, order.clone()).await;
            done(&client, name, order.clone()).await;
        }
        let pay = json!({"id": made["id"], "payment": {"key": "1", "method": "cod", "amount_minor": 240_000}});
        let paid = done(&client, "record_payment", pay.clone()).await;
        assert_eq!(done(&client, "record_payment", pay).await["id"], paid["id"]);
        let part = store.seen(&made).await["lines"][0]["parts"][0]["id"].clone();
        let back = json!({"order_id": made["id"], "key": "1", "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
        let back = done(&client, "create_return", back).await;
        done(&client, "approve_return", json!({"id": back["id"]})).await;
        let received = done(&client, "receive_return", json!({"id": back["id"]})).await;
        assert_eq!(received, done(&client, "get_return", json!({"id": back["id"]})).await);
        let refund = json!({"id": made["id"], "refund": {"key": "1", "method": "cod", "amount_minor": received["total_minor"]}});
        done(&client, "refund_order", refund.clone()).await;
        done(&client, "refund_order", refund).await;
        done(&client, "complete_order", order.clone()).await;
        let history = done(&client, "list_order_history", order).await;
        assert_eq!(history["data"][0]["action"], "completed");
        let returns = done(&client, "list_returns", json!({"status": "received"})).await;
        assert_eq!(returns["data"].as_array().unwrap().len(), 1);
        let methods = done(&client, "list_shipping_methods", json!({})).await;
        assert_eq!(methods["data"].as_array().unwrap().len(), 2);
        let set = json!({"org_id": root(&store).as_uuid(), "version": "*", "own": {"return_days": 3}});
        let set = done(&client, "set_order_settings", set).await;
        assert_eq!(set["effective"]["return_days"], json!(3));
        client.cancel().await.unwrap();
        audit(&store).await;
    })
    .await
    .unwrap();
}
