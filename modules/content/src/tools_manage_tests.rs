//! Tool MCP ghi chuyên mục / thẻ, chuyển hướng, phiên bản, link xem trước, sổ lệnh ẩn: cùng kết quả, permission, phiên bản, mã lỗi với
//! REST; việc không lấy lại được của agent thì chờ người duyệt. Chạy trên cả SQLite và PostgreSQL.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

use crate::org_tests::{app_with, call, entry, id, made};

/// Gọi tool; `Err`: mã lỗi (rỗng khi core chặn vì thiếu quyền).
async fn run(client: &McpClient, name: &str, args: Value) -> Result<Value, String> {
    let name = format!("content.{name}");
    let Ok(answer) = client.call_tool(tool(&name, args)).await else { return Err(String::new()) };
    let mut body = answer.structured_content.unwrap_or(Value::Null);
    if answer.is_error == Some(true) {
        return Err(body["code"].as_str().unwrap_or_default().to_owned());
    }
    Ok(body["data"].take())
}

/// Tool mà mọi lệnh qua MCP chờ duyệt: gọi, `who` duyệt ở REST, rồi gọi lại đúng lệnh đó. `client`: MCP của `who`.
async fn run_approved(
    app: &TestApp,
    who: &str,
    client: &McpClient,
    name: &str,
    args: Value,
) -> Result<Value, String> {
    let asked = client.call_tool(tool(&format!("content.{name}"), args.clone())).await.unwrap();
    let asked = asked.structured_content.unwrap();
    assert_eq!(asked["code"], "kernel.approval_pending", "{asked}");
    let uri = format!("{}/approve", asked["approval"]["url"].as_str().unwrap());
    let given = app.post(&uri).token(who).send().await.unwrap();
    assert!(given.status_code().is_success(), "{}", given.text());
    run(client, name, args).await
}

async fn get(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let (status, body) = call(app, "GET", uri, "north", None).await;
    (status, body["data"].clone())
}

#[tokio::test]
async fn chuyen_muc_va_chuyen_huong() {
    TestDatabase::run(async |test| {
        let (app, tree) = app_with(test, |builder, _| builder).await;
        let north = app.mcp("north").await.unwrap();
        let new = |name: &str, slug: &str| {
            json!({"kind": "category", "translations": [{"locale": "vi", "name": name, "slug": slug}]})
        };
        let one = run(&north, "create_term", new("Một", "mot")).await.unwrap();
        let two = run(&north, "create_term", new("Hai", "hai")).await.unwrap();
        assert_eq!(one["org_id"], json!(tree.a.as_uuid()));
        assert_eq!(one["translations"][0]["ai_label"], "ai_generated");
        let bad = json!({"kind": "category", "translations": [{"ten": "x"}]});
        assert_eq!(run(&north, "create_term", bad).await, Err("validation_failed".to_owned()));

        let (one, stale) = (id(&one), one["version"].clone());
        let more = json!([{"locale": "en", "name": "One", "slug": "one"}]);
        let edit = json!({"id": one, "version": stale, "translations": more});
        let edited = run(&north, "update_term", edit.clone()).await.unwrap();
        assert_eq!(edited["translations"].as_array().unwrap().len(), 2);
        assert_eq!(run(&north, "update_term", edit).await, Err("precondition_failed".to_owned()));
        let up = json!({"id": one, "version": edited["version"], "parent_id": id(&two)});
        let moved = run(&north, "move_term", up).await.unwrap();
        let mut stored = get(&app, &format!("/terms/{one}")).await.1;
        assert_eq!(stored["parent_id"], json!(id(&two)));
        assert_eq!(stored.take(), moved);
        let gone = run(&north, "delete_term", json!({"id": id(&two)})).await;
        assert_eq!(gone, Err("content.term_has_children".to_owned()));
        run(&north, "delete_term", json!({"id": one})).await.unwrap();
        assert_eq!(get(&app, &format!("/terms/{one}")).await.0, StatusCode::NOT_FOUND);

        let new = json!({"from_path": "/cu", "to_url": "/moi"});
        let redirect = run(&north, "create_redirect", new).await.unwrap();
        assert_eq!((&redirect["status_code"], &redirect["source"]), (&json!(301), &json!("manual")));
        let uri = format!("/redirects/{}", id(&redirect));
        let gone = json!({"id": id(&redirect), "version": "*", "status_code": 410});
        let gone = run(&north, "update_redirect", gone).await.unwrap();
        assert_eq!(get(&app, &uri).await.1, gone);
        let old = json!({"id": id(&redirect), "version": redirect["version"]});
        assert_eq!(run(&north, "delete_redirect", old).await, Err("precondition_failed".to_owned()));
        let now = json!({"id": id(&redirect), "version": gone["version"]});

        // Nhánh khác: như không có. Người chỉ đọc: không thấy tool.
        let south = app.mcp("south").await.unwrap();
        let other = run(&south, "delete_redirect", now.clone()).await;
        assert_eq!(other, Err("content.redirect_not_found".to_owned()));
        let other = run(&south, "delete_term", json!({"id": id(&two)})).await;
        assert_eq!(other, Err("content.term_not_found".to_owned()));
        let unit = app.mcp("unit").await.unwrap();
        assert_eq!(run(&unit, "delete_redirect", now.clone()).await, Err(String::new()));

        run(&north, "delete_redirect", now).await.unwrap();
        assert_eq!(get(&app, &uri).await.0, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn phien_ban_xem_truoc_va_so_lenh_an() {
    TestDatabase::run(async |test| {
        let (app, tree) = app_with(test, |builder, _| {
            builder.setting("APP_CONTENT_PREVIEW_SECRET", "0123456789abcdef0123456789abcdef")
        })
        .await;
        let post = id(&entry(&app, "north", Some(tree.a), "post", "Bài", "bai").await);
        let (north, south) = (app.mcp("north").await.unwrap(), app.mcp("south").await.unwrap());
        let this = json!({"id": post});
        for name in ["save_revision", "create_preview_token"] {
            let other = run(&south, name, this.clone()).await;
            assert_eq!(other, Err("content.entry_not_found".to_owned()), "{name}");
        }
        let revision = run(&north, "save_revision", this.clone()).await.unwrap();
        let uri = format!("/entries/{post}/revisions/{}", id(&revision));
        assert_eq!(get(&app, &uri).await.1, revision);
        let one = json!({"id": post, "revision_id": id(&revision)});
        run(&north, "delete_revision", one).await.unwrap();
        assert_eq!(get(&app, &uri).await.0, StatusCode::NOT_FOUND);

        let token = run(&north, "create_preview_token", this).await.unwrap();
        let uri = format!("/public/preview?token={}", token["token"].as_str().unwrap());
        assert_eq!(get(&app, &uri).await.1["title"], "Bài");

        let hide = json!({"source": "self_found", "reason": "illegal", "basis": "Điều 1"});
        made(&app, &format!("/entries/{post}/restrictions"), "north", hide).await;
        let (_, all) = call(&app, "GET", "/restrictions", "north", None).await;
        let restriction = id(&all["data"][0]);
        let shown = run(&north, "get_restriction", json!({"id": restriction})).await.unwrap();
        assert_eq!(get(&app, &format!("/restrictions/{restriction}")).await.1, shown);
        let other = run(&south, "get_restriction", json!({"id": restriction})).await;
        assert_eq!(other, Err("content.restriction_not_found".to_owned()));
        // Còn hiệu lực thì là chứng cứ: chưa xoá được.
        let erase = json!({"id": restriction, "erase_reason": "theo yêu cầu"});
        let kept =
            run_approved(&app, "north", &north, "erase_restriction_content", erase.clone()).await;
        assert_eq!(kept, Err("content.restriction_active".to_owned()));
        let lift = json!({"lift_reason": "nhầm"});
        made(&app, &format!("/restrictions/{restriction}/lift"), "north", lift).await;
        let erased = run_approved(&app, "north", &north, "erase_restriction_content", erase).await;
        let erased = erased.unwrap();
        assert_eq!(erased["id"], json!(restriction));
        let (_, detail) = get(&app, &format!("/restrictions/{restriction}")).await;
        assert_eq!(detail["content"], Value::Null);
    })
    .await
    .unwrap();
}
