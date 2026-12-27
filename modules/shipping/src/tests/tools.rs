//! Tool MCP: đủ mọi việc của nhân viên, cùng kết quả với REST.

use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::tool;

use super::*;

async fn ask(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    let answer = client.call_tool(tool(&format!("shipping.{name}"), args)).await.unwrap();
    (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
}

async fn done(client: &McpClient, name: &str, args: Value) -> Value {
    let (error, answer) = ask(client, name, args).await;
    assert!(!error, "{name}: {answer}");
    if answer["data"].is_array() { answer } else { answer["data"].clone() }
}

/// Endpoint của nhân viên nào cũng có tool cùng tên, trừ nhãn (có tên, địa chỉ người mua); phần của người mua, của hãng thì không có tool nào.
#[tokio::test]
async fn du_tool_cho_moi_viec_cua_nhan_vien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let document = serde_json::to_value(store.openapi()).unwrap();
        let without = ["/me", "/guest", "/public", "/webhooks"];
        let mut expected = Vec::new();
        for (path, item) in document["paths"].as_object().unwrap() {
            let Some(own) = path.strip_prefix("/api/v1/shipping") else { continue };
            if without.iter().any(|part| own.starts_with(part)) || own.ends_with("/label") {
                continue;
            }
            for operation in item.as_object().unwrap().values() {
                let Some(name) = operation["operationId"].as_str() else { continue };
                expected.push(name.replacen("shipping_", "shipping.", 1));
            }
        }
        expected.sort();
        let names = async |who: &str| {
            let client = store.mcp(who).await.unwrap();
            let tools = client.list_all_tools().await.unwrap();
            client.cancel().await.unwrap();
            let names = tools.iter().map(|tool| tool.name.to_string());
            let mut names: Vec<String> =
                names.filter(|name| name.starts_with("shipping.")).collect();
            names.sort();
            names
        };
        assert_eq!(names("boss").await, expected);
        assert!(expected.len() >= 30, "{expected:?}");
        assert_eq!(names("lan").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_lam_nhu_rest() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let org = root(&store).as_uuid();
        let client = store.mcp("boss").await.unwrap();
        let c = &client;
        // Cách giao, vùng, phí, nơi gửi.
        let made = done(c, "create_service", json!({"org_id": org, "service": {"kind": "own", "name": "Tool"}})).await;
        let own = json!({"id": made["id"]});
        assert_eq!(done(c, "get_service", own.clone()).await["name"], "Tool");
        let page = done(c, "list_services", json!({"limit": 1})).await;
        assert_eq!((page["data"].as_array().unwrap().len(), page["pagination"].is_object()), (1, true));
        let change = json!({"id": made["id"], "version": made["version"], "service": {"kind": "own", "name": "Tool 2"}});
        store.app.clock().advance(Duration::from_secs(1));
        assert_eq!(done(c, "update_service", change.clone()).await["name"], "Tool 2");
        assert!(ask(c, "update_service", change).await.0, "phiên bản cũ");
        assert!(ask(c, "delete_service", json!({"id": made["id"], "version": " "})).await.0, "`version` rỗng là lỗi, không phải là `*`");
        let zone = done(c, "create_zone", json!({"org_id": org, "zone": {"name": "HN", "areas": [{"province_code": "01"}]}})).await;
        assert_eq!(done(c, "get_zone", json!({"id": zone["id"]})).await["name"], "HN");
        assert_eq!(done(c, "list_zones", json!({})).await["data"].as_array().unwrap().len(), 1);
        done(c, "update_zone", json!({"id": zone["id"], "version": "*", "zone": {"name": "HN 2", "areas": [{"province_code": "01"}]}})).await;
        done(c, "create_tariff", json!({"id": made["id"], "tariff": {"rates": [{"fee_minor": 7_000, "min_days": 1, "max_days": 3, "zone_id": zone["id"]}]}})).await;
        let later = done(c, "create_tariff", json!({"id": made["id"], "tariff": {"starts_at": "2027-01-01T00:00:00Z", "rates": [{"fee_minor": 1, "min_days": 1, "max_days": 3}]}})).await;
        assert_eq!(done(c, "list_tariffs", own.clone()).await["data"].as_array().unwrap().len(), 2);
        done(c, "delete_tariff", json!({"id": made["id"], "tariff_id": later["id"]})).await;
        let ask_fee = json!({"province_code": "01", "commune_code": "00004", "goods": [{"variant_id": pan, "quantity": 1}], "goods_minor": 100_000});
        let quote = done(c, "quote_delivery", ask_fee.clone()).await;
        assert_eq!(quote, ok(&store, "boss", "POST", "/shipping/quote", Some(ask_fee)).await);
        done(c, "switch_service", json!({"id": made["id"], "org_id": org, "active": false})).await;
        done(c, "delete_service", json!({"id": made["id"], "version": "*"})).await;
        done(c, "delete_zone", json!({"id": zone["id"], "version": "*"})).await;
        let sender = done(c, "get_sender", json!({"org_id": org})).await;
        done(c, "set_sender", json!({"org_id": org, "version": sender["version"], "sender": {"name": "Kho", "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "9"}})).await;
        assert_eq!(done(c, "list_carriers", json!({})).await["data"][0]["name"], "fake");
        // Kiện, từng bước, tiền.
        let order = store.order(&store.fake, &pan).await;
        let parcel = done(c, "create_parcel", json!({"order_id": order["id"]})).await;
        let own = json!({"id": parcel["id"]});
        assert_eq!(done(c, "get_parcel", own.clone()).await, store.seen(&parcel).await);
        assert_eq!(done(c, "list_parcels", json!({"status": "waiting"})).await["data"][0]["id"], parcel["id"]);
        done(c, "update_parcel", json!({"id": parcel["id"], "version": "*", "change": {"note": "x"}})).await;
        done(c, "book_parcel", own.clone()).await;
        store.app.clock().advance(Duration::from_mins(5));
        done(c, "record_parcel_status", json!({"id": parcel["id"], "step": {"status": "delivered"}})).await;
        done(c, "retry_parcel", own.clone()).await;
        assert_eq!(done(c, "list_parcel_history", own).await["data"].as_array().unwrap().len(), 2);
        let cash = done(c, "list_collections", json!({"state": "open"})).await["data"][0].clone();
        let record = json!({"id": cash["id"], "cash": {"collected_minor": 125_000}});
        assert_eq!(done(c, "record_collection", record).await["state"], "recorded");
        assert_eq!(done(c, "get_collection", json!({"id": cash["id"]})).await["odd"], false);
        done(c, "check_collection", json!({"id": cash["id"], "version": "*", "check": {"note": "khớp"}})).await;
        done(c, "list_updates", json!({"state": "refused"})).await;
        assert_eq!(done(c, "get_stats", json!({})).await["delivered"], 1);
        let parcel = store.packed(&store.own, &pan).await.1;
        assert_eq!(done(c, "cancel_parcel", json!({"id": parcel["id"], "note": "thôi"})).await["status"], "cancelled");
        client.cancel().await.unwrap();
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}
