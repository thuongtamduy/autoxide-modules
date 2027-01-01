//! Gỡ ẩn qua MCP trong lúc khách chỉ đọc: xin, duyệt và chạy được như lúc thường; lệnh khác thì vẫn phải chờ khách hết chỉ đọc.
//! Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{ALL, call, entry as entry_at, id, publish};
use crate::restrictions_public_tests::{lift, restrict};

/// Gọi một tool của `content`; trả (có lỗi không, nội dung).
async fn run(client: &McpClient, name: &str, args: &Value) -> (bool, Value) {
    let name = format!("content.{name}");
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

async fn hidden(app: &TestApp, post: &str) -> Value {
    call(app, "GET", &format!("/entries/{post}"), "ada", None).await.1["data"].clone()
}

#[tokio::test]
async fn go_an_qua_mcp_khi_khach_chi_doc() {
    TestDatabase::run(async |test| {
        let names = ALL.iter().map(|name| (*name).to_owned());
        let bot = Principal::new(Uuid::from_u128(0xa9e), names).with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test).tenant("acme").user_in("acme", "ada", 2, &ALL);
        let app = app.principal_in("acme", "bot", bot).module(crate::module());
        let app = app.build().await.unwrap();
        let mut posts = Vec::new();
        for slug in ["mot", "hai", "ba"] {
            let post = id(&entry_at(&app, "ada", None, "post", slug, slug).await);
            publish(&app, "ada", &post).await;
            let restriction = restrict(&app, "ada", &post).await;
            posts.push((post, restriction));
        }
        let bot = app.mcp("bot").await.unwrap();
        let up = async |at: usize| {
            let (post, restriction) = &posts[at];
            let version = hidden(&app, post).await["version"].clone();
            json!({"id": restriction, "version": version, "lift_reason": "Đã xử lý"})
        };
        // Xin từ lúc khách còn ghi được.
        let (second, third) = (up(1).await, up(2).await);
        let to_publish = ask(&bot, "lift_restriction_and_publish", &second).await;
        let before = ask(&bot, "lift_restriction", &third).await;
        app.set_read_only("acme", true).await.unwrap();

        // Gỡ ẩn: cả vòng xin, duyệt, chạy diễn ra lúc chỉ đọc, và mỗi lần duyệt chỉ chạy một lần.
        let first = up(0).await;
        let request = ask(&bot, "lift_restriction", &first).await;
        assert_eq!(hidden(&app, &posts[0].0).await["restricted"], true);
        assert_eq!(decide(&app, &request, "approve").await, (200, String::new()));
        let (error, done) = run(&bot, "lift_restriction", &first).await;
        assert!(!error, "{done}");
        assert_eq!(done["data"]["entry_restricted"], false, "{done}");
        ask(&bot, "lift_restriction", &first).await;
        assert_eq!(decide(&app, &before, "approve").await, (200, String::new()));
        assert!(!run(&bot, "lift_restriction", &third).await.0);

        // Gỡ ẩn kèm đăng là biên tập: không xin được, không chạy được, và yêu cầu xin từ trước còn chờ.
        let frozen = (403, "tenant_read_only".to_owned());
        let (error, answer) = run(&bot, "lift_restriction_and_publish", &second).await;
        assert!(error && answer["code"] == "tenant_read_only", "{answer}");
        assert_eq!(decide(&app, &to_publish, "approve").await, frozen);
        assert_eq!(hidden(&app, &posts[1].0).await["restricted"], true);
        app.set_read_only("acme", false).await.unwrap();
        assert_eq!(decide(&app, &to_publish, "approve").await, (200, String::new()));
        let (error, done) = run(&bot, "lift_restriction_and_publish", &second).await;
        assert!(!error, "{done}");
        assert_eq!(done["data"]["entry_restricted"], false, "{done}");

        // Từ chối thì lúc nào cũng được.
        let (post, _) = &posts[0];
        let again = restrict(&app, "ada", post).await;
        lift(&app, "ada", &again).await;
        let erase = json!({"id": again, "erase_reason": "x"});
        let request = ask(&bot, "erase_restriction_content", &erase).await;
        app.set_read_only("acme", true).await.unwrap();
        assert_eq!(decide(&app, &request, "approve").await, frozen);
        assert_eq!(decide(&app, &request, "reject").await, (200, String::new()));
    })
    .await
    .unwrap();
}
