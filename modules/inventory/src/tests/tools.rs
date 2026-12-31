//! Tool MCP: đủ mọi việc của REST, cùng kết quả, cùng quyền, cùng mã lỗi.

use autoxide_kernel::access::{ActorKind, Principal};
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
        assert!(expected.len() >= 56, "{expected:?}");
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
        assert_eq!(reading.len(), 22, "{reading:?}");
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
        assert_eq!(done(&ada, "list_count_sheet", json!({"id": count["id"]})).await["data"][0]["counted"], true);
        ok(&app, "ada", "POST", &format!("/counts/{}/post", id(&count)), Some(json!({}))).await;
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

/// Các tool của phần mua hàng, giá vốn, sê-ri, giao từng phần: làm như REST.
#[tokio::test]
async fn tool_mua_hang_va_se_ri() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let root = root(&app).as_uuid();
        let house = warehouse(&app, "K1", json!({})).await;
        let to = warehouse(&app, "K2", json!({})).await;
        let pan = goods(&app, "CHAO").await;
        let own = done(&ada, "create_supplier", json!({"code": "ncc", "name": "Một", "org_id": root})).await;
        let change = json!({"id": own["id"], "version": own["version"], "code": "NCC", "name": "Hai", "active": true});
        let own = done(&ada, "update_supplier", change).await;
        assert_eq!(done(&ada, "get_supplier", json!({"id": own["id"]})).await, own);
        assert_eq!(done(&ada, "list_suppliers", json!({"warehouse_id": house})).await["data"], json!([own]));

        let line = json!([{"variant_id": pan, "quantity": 4, "unit_cost_minor": 50}]);
        let order = done(&ada, "create_purchase", json!({"warehouse_id": house, "supplier_id": own["id"], "lines": line})).await;
        let more = json!([{"variant_id": pan, "quantity": 5, "unit_cost_minor": 50}]);
        let order = done(&ada, "update_purchase", json!({"id": order["id"], "version": order["version"], "lines": more})).await;
        let come = |version: &Value| json!({"id": order["id"], "version": version, "lines": [{"line_id": order["lines"][0]["id"], "quantity": 4, "serials": ["A"]}]});
        let (error, problem) = ask(&ada, "receive_purchase", come(&json!("*"))).await;
        assert!(error && problem.to_string().contains("version"), "{problem}");
        done(&ada, "receive_purchase", come(&order["version"])).await;
        assert_eq!(done(&ada, "close_purchase", json!({"id": order["id"], "version": "*"})).await["status"], "closed");
        let got = done(&ada, "get_purchase", json!({"id": order["id"]})).await;
        assert_eq!(done(&ada, "list_purchases", json!({"status": "closed"})).await["data"], json!([got]));

        let costs = json!({"warehouse_id": house, "currency": "VND", "lines": [{"variant_id": pan, "add_minor": 40}]});
        ok(&app, "ada", "POST", "/costs", Some(costs)).await;
        let costs = done(&ada, "get_unit_costs", json!({"variant_ids": [pan]})).await;
        assert_eq!(costs["variants"], json!([{"variant_id": pan, "amount_minor": 60, "currency": "VND", "goods": 4}]));

        done(&ada, "register_serials", json!({"warehouse_id": house, "variant_id": pan, "serials": ["B", "C"]})).await;
        let wrong = json!({"warehouse_id": house, "variant_id": pan, "serials": ["C"]});
        assert_eq!(ok(&app, "ada", "POST", "/serials/remove", Some(wrong)).await["removed"], 1);
        let lines = |n: i64| json!([{"variant_id": pan, "quantity": n}]);
        let held = done(&ada, "create_hold", json!({"key": "m", "org_id": root, "lines": lines(1)})).await;
        done(&ada, "change_hold", json!({"id": held["id"], "lines": lines(2)})).await;
        done(&ada, "pick_serials", json!({"id": held["id"], "warehouse_id": house, "lines": [{"variant_id": pan, "serials": ["B"]}]})).await;
        done(&ada, "commit_hold_part", json!({"id": held["id"], "key": "p", "lines": lines(1)})).await;
        let sold = done(&ada, "list_serials", json!({"state": "sold"})).await;
        assert_eq!(sold["data"][0]["code"], "B");
        assert_eq!(done(&ada, "list_serial_moves", json!({"id": sold["data"][0]["id"]})).await["data"].as_array().unwrap().len(), 2);

        let sending = json!({"from_warehouse_id": house, "to_warehouse_id": to, "lines": lines(2), "key": "t"});
        let sent = done(&ada, "send_transfer", sending).await;
        let short = json!({"id": sent["id"], "version": sent["version"], "lines": [{"line_id": sent["lines"][0]["id"], "received": 0}]});
        let short = done(&ada, "receive_transfer", short).await;
        let settle = format!("/transfers/{}/settle", id(&short));
        let settled = ok(&app, "ada", "POST", &settle, Some(json!({}))).await;
        assert_eq!(settled["lines"][0]["lost"], 2);
        let fix = json!({"warehouse_id": house, "reason": "found", "lines": lines(1)});
        assert_eq!(ok(&app, "ada", "POST", "/adjustments", Some(fix)).await["kind"], "adjustment");
        done(&ada, "list_reorder", json!({"warehouse_id": house})).await;
        // Điều chỉnh qua `post_movement` thì ai gọi bằng MCP cũng bị từ chối.
        let (error, problem) = ask(&ada, "post_movement", adjustment(&house, &pan, 1)).await;
        assert!(error && problem.to_string().contains("inventory.needs_a_person"), "{problem}");
        ada.cancel().await.unwrap();
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// AI agent không tự sửa được tồn hay giá vốn: lệnh có người duyệt thì chờ, lệnh không có chỗ duyệt thì từ chối.
#[tokio::test]
async fn agent_khong_tu_sua_ton() {
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(0xa9), everything().into_iter().map(str::to_owned))
            .with_actor_kind(ActorKind::Agent);
        let app = builder(test).principal("agent", agent).build().await.unwrap();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 5)).await;
        let own = |uri: &str| format!("/inventory{uri}");
        for body in [adjustment(&house, &pan, -1), {
            let mut body = receipt(&house, &pan, 1);
            (body["kind"], body["reason"], body["take_held"]) = (json!("issue"), json!("sample"), json!(true));
            body
        }] {
            let (status, answer) = call(&app, "agent", "POST", &own("/movements"), "*", Some(body)).await;
            assert_eq!((status.as_u16(), &answer["code"]), (403, &json!("inventory.needs_a_person")), "{answer}");
        }
        let fix = json!({"warehouse_id": house, "reason": "damage", "lines": [{"variant_id": pan, "quantity": -1}]});
        let cost = json!({"warehouse_id": house, "currency": "VND", "lines": [{"variant_id": pan, "unit_cost_minor": 1}]});
        for (uri, body) in [("/adjustments", fix), ("/costs", cost)] {
            let (status, answer) = call(&app, "agent", "POST", &own(uri), "*", Some(body)).await;
            assert!(status.as_u16() != 201 && status.as_u16() < 500, "{uri}: {status} {answer}");
        }
        // Nhập và xuất hàng thường thì agent làm được.
        post_as(&app, "agent", receipt(&house, &pan, 2)).await;
        assert_eq!(numbers(&app, &house, &pan).await, (7, 0, 7));
        audit(&app).await;
    })
    .await
    .unwrap();
}

async fn post_as(app: &TestApp, who: &str, body: Value) {
    ok(app, who, "POST", "/movements", Some(body)).await;
}

/// Năm lệnh phải có người duyệt: qua MCP thì phiên của người, tài khoản dịch vụ, app hay agent đều phải chờ, không ai duyệt được ngay ở MCP, và chưa duyệt thì không gì
/// đổi. Người duyệt ở REST rồi thì đúng lệnh đó chạy đúng một lần.
#[tokio::test]
async fn qua_mcp_thi_khong_ai_tu_duyet() {
    TestDatabase::run(async |test| {
        let one = |kind: ActorKind, at: u128| {
            let all = everything().into_iter().map(str::to_owned);
            Principal::new(Uuid::from_u128(at), all).with_actor_kind(kind)
        };
        let app = builder(test)
            .principal("agent", one(ActorKind::Agent, 0xa9))
            .principal("service", one(ActorKind::Service, 0x5e))
            .principal("app", one(ActorKind::App, 0xa4))
            .build()
            .await
            .unwrap();
        let house = warehouse(&app, "K1", json!({})).await;
        let to = warehouse(&app, "K2", json!({})).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, priced(&house, &pan, 9, 100)).await;
        let own = json!({"warehouse_id": house, "variant_id": pan, "serials": ["A"]});
        ok(&app, "ada", "POST", "/serials", Some(own.clone())).await;
        let lines = json!([{"variant_id": pan, "quantity": 2}]);
        let sending = json!({"from_warehouse_id": house, "to_warehouse_id": to, "lines": lines});
        let sent = ok(&app, "ada", "POST", "/transfers", Some(sending)).await;
        let none = json!({"lines": [{"line_id": sent["lines"][0]["id"], "received": 0}]});
        let short = ok(&app, "ada", "POST", &format!("/transfers/{}/receive", id(&sent)), Some(none)).await;
        let start = json!({"warehouse_id": house});
        let count = id(&ok(&app, "ada", "POST", "/counts", Some(start)).await);
        let seen = json!({"lines": [{"variant_id": pan, "counted": 5}]});
        let count = ok(&app, "ada", "PUT", &format!("/counts/{count}/lines"), Some(seen)).await;

        let calls = [
            ("adjust_stock", json!({"warehouse_id": house, "reason": "found", "lines": lines})),
            ("set_costs", json!({"warehouse_id": house, "currency": "VND", "lines": [{"variant_id": pan, "unit_cost_minor": 1}]})),
            ("post_count", json!({"id": count["id"], "version": count["version"]})),
            ("settle_transfer", json!({"id": short["id"], "version": short["version"]})),
            ("remove_serials", own.clone()),
        ];
        let before = (listed(&app, "ada", "/ledger").await, listed(&app, "ada", "/serials").await);
        for who in ["ada", "service", "app", "agent"] {
            let client = app.mcp(who).await.unwrap();
            for (name, args) in &calls {
                let (error, answer) = ask(&client, name, args.clone()).await;
                assert!(error && answer["code"] == "kernel.approval_pending", "{who} {name}: {answer}");
                // Tự duyệt qua MCP thì không, dù là phiên của người đủ quyền.
                let decide = json!({"id": answer["approval"]["id"], "decision": "approve"});
                let decided = client.call_tool(tool("kernel.decide_approval", decide)).await;
                if who == "ada" {
                    let told = decided.unwrap().structured_content.unwrap();
                    assert_eq!(told["code"], "kernel.approval_outside_mcp", "{name}: {told}");
                } else {
                    // Khoá và app không thấy tool này.
                    assert!(!decided.is_ok_and(|answer| answer.is_error != Some(true)), "{who} {name}");
                }
            }
            // Lệnh trên một phiếu: phải nêu đúng phiên bản, người duyệt đồng ý cho đúng bản đã xem.
            for (name, paper) in [("post_count", &count), ("settle_transfer", &short)] {
                for args in [json!({"id": paper["id"]}), json!({"id": paper["id"], "version": "*"})] {
                    let (error, answer) = ask(&client, name, args).await;
                    assert!(error && answer["code"] == "kernel.approval_version_required", "{name}: {answer}");
                }
            }
            client.cancel().await.unwrap();
        }
        // Agent xin qua REST thì được ghi nhận là đang chờ (202), chưa gì chạy.
        let version = |row: &Value| row["version"].as_str().unwrap().to_owned();
        for (uri, version, (_, body)) in [
            ("/adjustments".to_owned(), "*".to_owned(), &calls[0]),
            ("/costs".to_owned(), "*".to_owned(), &calls[1]),
            (format!("/counts/{}/post", id(&count)), version(&count), &("", json!({}))),
            (format!("/transfers/{}/settle", id(&short)), version(&short), &("", json!({}))),
            ("/serials/remove".to_owned(), "*".to_owned(), &calls[4]),
        ] {
            let body = Some(body.clone()).filter(|body| !body.is_null());
            let uri = format!("/inventory{uri}");
            let (status, answer) = call(&app, "agent", "POST", &uri, &version, body).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{uri}: {answer}");
        }
        let after = (listed(&app, "ada", "/ledger").await, listed(&app, "ada", "/serials").await);
        assert_eq!(before, after);

        // Người duyệt xong thì agent gửi lại đúng lệnh đó, và nó chạy đúng một lần.
        let remove = async |approval: Option<&str>| {
            let mut request = app.post("/api/v1/inventory/serials/remove").token("agent").json(own.clone());
            if let Some(approval) = approval {
                request = request.header("autoxide-approval", approval);
            }
            let answer = request.send().await.unwrap();
            (answer.status_code().as_u16(), answer.json())
        };
        let (status, asked) = remove(None).await;
        assert_eq!(status, 202, "{asked}");
        let approval = id(&asked["data"]);
        let uri = format!("/kernel/approvals/{approval}/approve");
        let (status, answer) = call(&app, "ada", "POST", &uri, "*", None).await;
        assert!(status.is_success(), "{answer}");
        let (status, answer) = remove(Some(&approval)).await;
        assert_eq!((status, &answer["data"]["removed"]), (200, &json!(1)), "{answer}");
        assert!(remove(Some(&approval)).await.0 >= 400);
        assert_eq!(listed(&app, "ada", "/serials?state=in_stock").await.len(), 0);

        // Cũng vậy qua MCP: duyệt xong thì gọi lại đúng lệnh đó, chạy đúng một lần; phiên của người cũng phải chờ như agent.
        for who in ["agent", "ada"] {
            let client = app.mcp(who).await.unwrap();
            let before = numbers(&app, &house, &pan).await.0;
            let (_, asked) = ask(&client, "adjust_stock", calls[0].1.clone()).await;
            let uri = format!("{}/approve", asked["approval"]["url"].as_str().unwrap());
            let given = app.post(&uri).token("ada").send().await.unwrap();
            assert!(given.status_code().is_success(), "{who}: {}", given.text());
            done(&client, "adjust_stock", calls[0].1.clone()).await;
            assert_eq!(numbers(&app, &house, &pan).await.0, before + 2, "{who}");
            let (error, again) = ask(&client, "adjust_stock", calls[0].1.clone()).await;
            assert!(error && again["approval"]["previous"]["status"] == "used", "{who}: {again}");
            assert_eq!(numbers(&app, &house, &pan).await.0, before + 2, "{who}");
            client.cancel().await.unwrap();
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Huỷ phần còn lại của phiếu đã nhận một phần là nói phần đó đi đâu, như giải quyết chênh lệch: agent và MCP không tự làm được. Phiếu chưa nhận gì thì được.
#[tokio::test]
async fn agent_khong_huy_phieu_da_nhan_mot_phan() {
    TestDatabase::run(async |test| {
        let all = everything().into_iter().map(str::to_owned);
        let agent = Principal::new(Uuid::from_u128(0xa9), all).with_actor_kind(ActorKind::Agent);
        let app = builder(test).principal("agent", agent).build().await.unwrap();
        let (from, to) =
            (warehouse(&app, "K1", json!({})).await, warehouse(&app, "K2", json!({})).await);
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&from, &pan, 10)).await;
        let body = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 5}]});
        let (whole, part) = (
            ok(&app, "ada", "POST", "/transfers", Some(body.clone())).await,
            ok(&app, "ada", "POST", "/transfers", Some(body)).await,
        );
        let one = json!({"lines": [{"line_id": part["lines"][0]["id"], "received": 1}]});
        part_came(&app, "agent", &id(&part), one).await;
        let refusal = (403, "inventory.needs_a_person");
        let cancel = |sent: &Value| format!("/transfers/{}/cancel", id(sent));
        refused(&app, "agent", "POST", &cancel(&part), None, refusal).await;
        let sure = Some(json!({"despite_correction": true}));
        refused(&app, "agent", "POST", &cancel(&whole), sure, refusal).await;
        let client = app.mcp("ada").await.unwrap();
        let (error, answer) =
            ask(&client, "cancel_transfer", json!({"id": part["id"], "version": "*"})).await;
        assert!(error && answer.to_string().contains(refusal.1), "{answer}");
        client.cancel().await.unwrap();
        assert_eq!(numbers(&app, &from, &pan).await.0, 0);

        ok(&app, "agent", "POST", &cancel(&whole), None).await;
        ok(&app, "ada", "POST", &cancel(&part), None).await;
        assert_eq!(numbers(&app, &from, &pan).await.0, 9);
        audit(&app).await;
    })
    .await
    .unwrap();
}
