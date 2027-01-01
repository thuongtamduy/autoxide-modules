//! Gỡ ẩn qua MCP trong lúc khách chỉ đọc: xin, duyệt và chạy được như lúc thường; xoá chứng cứ thì vẫn phải chờ khách hết chỉ đọc.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestDatabase, tool};
use uuid::Uuid;

use super::*;
use crate::tests::{ALL, id, ok_as, on_sale, simple};

/// Gọi một tool của `catalog`; trả (có lỗi không, nội dung).
async fn run(client: &McpClient, name: &str, args: &Value) -> (bool, Value) {
    let name = format!("catalog.{name}");
    let answer = client.call_tool(tool(&name, args.clone())).await.unwrap();
    (answer.is_error == Some(true), answer.structured_content.unwrap())
}

/// Địa chỉ của yêu cầu duyệt mà lệnh vừa tạo.
async fn ask(client: &McpClient, name: &str, args: &Value) -> String {
    let (error, answer) = run(client, name, args).await;
    assert!(error && answer["code"] == "kernel.approval_pending", "{name}: {answer}");
    answer["approval"]["url"].as_str().unwrap().to_owned()
}

/// `ada` quyết một yêu cầu: (mã HTTP, mã lỗi).
async fn decide(app: &TestApp, request: &str, how: &str) -> (u16, String) {
    let call = app.post(&format!("{request}/{how}")).token("ada");
    let call = if how == "reject" { call.json(json!({"reason": "x"})) } else { call };
    let answer = call.send().await.unwrap();
    let code = answer.json()["code"].as_str().unwrap_or_default().to_owned();
    (answer.status_code().as_u16(), code)
}

#[tokio::test]
async fn go_an_qua_mcp_khi_khach_chi_doc() {
    TestDatabase::run(async |test| {
        let names = ALL.map(str::to_owned);
        let bot = Principal::new(Uuid::from_u128(0xb07), names).with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "ada", 1, &ALL)
            .principal_in("acme", "bot", bot)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let uri = format!("/products/{}", id(&on_sale(&app, "ada", simple("Một", "MOT")).await));
        let old = restrict(&app, &uri, complaint()).await;
        lift(&app, &old).await;
        let done = restrict(&app, &uri, complaint()).await;
        let bot = app.mcp("bot").await.unwrap();
        // Xin từ lúc khách còn ghi được.
        let erase = json!({"id": old["restriction"]["id"], "erase_reason": "x"});
        let erasing = ask(&bot, "erase_catalog_restriction_evidence", &erase).await;
        app.set_read_only("acme", true).await.unwrap();

        let shown = ok_as(&app, "ada", "GET", &uri, None).await;
        let up = json!({"id": done["restriction"]["id"], "version": shown["version"], "lift_reason": "Đã xử lý"});
        let request = ask(&bot, "lift_catalog_restriction", &up).await;
        assert_eq!(decide(&app, &request, "approve").await, (200, String::new()));
        let (error, lifted) = run(&bot, "lift_catalog_restriction", &up).await;
        assert!(!error, "{lifted}");
        let now = format!("/restrictions/{}", done["restriction"]["id"].as_str().unwrap());
        let now = ok_as(&app, "ada", "GET", &now, None).await;
        assert!(now["restriction"]["lifted_at"].is_string(), "{now}");
        // Một lần duyệt chỉ chạy một lần.
        ask(&bot, "lift_catalog_restriction", &up).await;

        // Xoá chứng cứ không có hạn luật đặt: không chạy, không duyệt được, nhưng từ chối được.
        let (error, answer) = run(&bot, "erase_catalog_restriction_evidence", &erase).await;
        assert!(error && answer["code"] == "tenant_read_only", "{answer}");
        let frozen = (403, "tenant_read_only".to_owned());
        assert_eq!(decide(&app, &erasing, "approve").await, frozen);
        assert_eq!(decide(&app, &erasing, "reject").await, (200, String::new()));
    })
    .await
    .unwrap();
}
