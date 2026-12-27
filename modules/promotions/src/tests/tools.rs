//! Tool MCP: đủ mọi việc của nhân viên, cùng kết quả với REST; việc cho đi tiền mà AI agent gọi thì phải có người duyệt.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::tool;

use super::*;

async fn ask(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    let answer = client.call_tool(tool(&format!("promotions.{name}"), args)).await.unwrap();
    let error = answer.is_error == Some(true);
    let seen = answer.structured_content.clone().unwrap_or_else(|| json!(format!("{answer:?}")));
    (error, seen)
}

async fn done(client: &McpClient, name: &str, args: Value) -> Value {
    let (error, answer) = ask(client, name, args).await;
    assert!(!error, "{name}: {answer}");
    if answer["data"].is_array() { answer } else { answer["data"].clone() }
}

/// Endpoint của nhân viên nào cũng có tool cùng tên; phần công khai của website thì không.
#[tokio::test]
async fn du_tool_cho_moi_viec_cua_nhan_vien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let document = serde_json::to_value(store.openapi()).unwrap();
        let mut expected = Vec::new();
        for (path, item) in document["paths"].as_object().unwrap() {
            let Some(own) = path.strip_prefix("/api/v1/promotions") else { continue };
            if own.starts_with("/public") {
                continue;
            }
            for operation in item.as_object().unwrap().values() {
                let Some(name) = operation["operationId"].as_str() else { continue };
                expected.push(name.replacen("promotions_", "promotions.", 1));
            }
        }
        expected.sort();
        let client = store.mcp("boss").await.unwrap();
        let tools = client.list_all_tools().await.unwrap();
        let mut names: Vec<String> = tools
            .iter()
            .map(|tool| tool.name.to_string())
            .filter(|name| name.starts_with("promotions."))
            .collect();
        names.sort();
        client.cancel().await.unwrap();
        assert_eq!(names, expected);
        assert_eq!(names.len(), 27, "{names:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_lam_nhu_rest() {
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(0xa1), everything().into_iter().map(str::to_owned));
        let agent = agent.with_actor_kind(ActorKind::Agent);
        let app = people(builder(test)).principal("agent", agent).build().await.unwrap();
        let store = stock_up(app).await;
        let pan = store.goods("CHAO", 100_000).await;
        let root = root(&store).as_uuid();
        let client = store.mcp("boss").await.unwrap();
        let agent = store.mcp("agent").await.unwrap();
        let made = done(&client, "create_program", json!({"program": plan(json!({"trigger": "code"}))})).await;
        let own = id(&made);
        assert_eq!(done(&client, "get_program", json!({"id": own})).await, store.program(&own).await);
        let (error, _) = ask(&client, "update_program", json!({"id": own, "version": " ", "program": plan(json!({}))})).await;
        assert!(error, "`version` rỗng là lỗi, không phải là `*`");
        let changed = json!({"id": own, "version": made["version"], "program": plan(json!({"trigger": "code", "name": "Khác"}))});
        assert_eq!(done(&client, "update_program", changed).await["name"], "Khác");
        assert_eq!(done(&client, "check_program", json!({"id": own})).await["ready"], json!(true));
        // Bật, thêm mã, nới mã, sinh mã: agent phải chờ người duyệt, nên không gì đổi.
        for (name, args) in [
            ("activate_program", json!({"id": own, "version": "*"})),
            ("create_code", json!({"program_id": own, "code": "ABC", "terms": {}})),
            ("create_code_batch", json!({"program_id": own, "key": "k", "quantity": 1})),
        ] {
            let (error, answer) = ask(&agent, name, args).await;
            assert!(error && answer.to_string().contains("approval"), "{name}: {answer}");
        }
        assert_eq!(store.program(&own).await["status"], "draft");
        ok(&store, "boss", "POST", &format!("/promotions/programs/{own}/activate"), None).await;
        let code = ok(&store, "boss", "POST", "/promotions/codes", Some(json!({"program_id": own, "code": "ABC", "terms": {}}))).await;
        let (error, answer) = ask(&agent, "update_code", json!({"id": code["id"], "version": "*", "terms": {}})).await;
        assert!(error && answer.to_string().contains("approval"), "{answer}");
        assert_eq!(done(&client, "search_code", json!({"code": "a-b-c"})).await, code);
        assert_eq!(done(&client, "get_code", json!({"id": code["id"]})).await, code);
        let listed = done(&client, "list_codes", json!({"program_id": own})).await;
        assert_eq!(listed["data"], json!([code]));
        let trial = json!({"org_id": root, "lines": [{"variant_id": pan, "quantity": 2}], "codes": ["abc"], "locale": "en"});
        let trial = done(&client, "evaluate_basket", trial).await;
        assert_eq!((minor(&trial, "total_minor"), &trial["steps"][0]["explanation"]), (180_000, &json!("10% off VND 200,000 of goods it applies to: VND 20,000 less")));
        store.guest_buys(&[(&pan, 1)], typed(&["abc"])).await;
        assert_eq!(done(&client, "list_uses", json!({"program_id": own})).await["data"].as_array().unwrap().len(), 1);
        assert_eq!(minor(&done(&client, "get_program_report", json!({"id": own})).await, "held"), 1);
        let batches = done(&client, "list_code_batches", json!({})).await;
        assert_eq!(batches["data"], json!([]));
        let settings = done(&client, "get_promotion_settings", json!({"org_id": root})).await;
        let mut set = settings["own"].clone();
        set["max_codes"] = json!(2);
        let set = done(&client, "set_promotion_settings", json!({"org_id": root, "version": settings["version"], "own": set})).await;
        assert_eq!((&set["effective"]["max_codes"], &set["effective"]["seller_name"]), (&json!(2), &json!("Cửa hàng Ví Dụ")));
        done(&client, "switch_unit_program", json!({"org_id": root, "id": own, "enabled": false, "reason": "other"})).await;
        let units = done(&client, "list_unit_programs", json!({"org_id": root})).await;
        assert_eq!(units["data"][0]["enabled"], json!(false));
        assert_eq!(done(&client, "list_program_units", json!({"id": own})).await["data"].as_array().unwrap().len(), 1);
        done(&client, "pause_program", json!({"id": own, "version": "*", "reason": "mistake"})).await;
        done(&client, "end_program", json!({"id": own, "version": "*", "reason": "mistake"})).await;
        let draft = done(&client, "create_program", json!({"program": plan(json!({}))})).await;
        done(&client, "delete_program", json!({"id": draft["id"], "version": "*"})).await;
        assert_eq!(done(&client, "list_programs", json!({"limit": 5})).await["data"].as_array().unwrap().len(), 1);
        client.cancel().await.unwrap();
        agent.cancel().await.unwrap();
        audit(&store).await;
    })
    .await
    .unwrap();
}
