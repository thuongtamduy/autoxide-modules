//! Test nhãn AI (`ai_label.rs`), quyền `_own` của agent và gửi duyệt (`review.rs`), trên database `TEST_DATABASE_URL`
//! chọn (SQLite hay PostgreSQL; `./check.sh` chạy cả hai).

use std::sync::Arc;

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tests::events;

pub(crate) const PUBLISHER: [&str; 5] =
    ["content.read", "content.write", "content.delete", "content.publish", "content.manage"];
const AGENT_OWN: [&str; 3] = ["content.read", "content.write_own", "content.delete_own"];
const ADA: u128 = 0xada;
const EVE: u128 = 0xe7e;
const OWNER: u128 = 0x0a1;

/// Principal của một API key loại `agent` của tài khoản `user`.
fn agent(user: u128, key: u128, permissions: &[&str]) -> Principal {
    Principal::new(Uuid::from_u128(user), permissions.iter().map(|name| (*name).to_owned()))
        .via_api_key(Uuid::from_u128(key))
        .with_actor_kind(ActorKind::Agent)
}

/// `ada`, `eve`: người có mọi quyền nội dung. `bot`: agent chỉ có `_own` (khoá 1 của tài khoản `OWNER`); `bot2`: khoá
/// khác của cùng tài khoản; `pubbot`: agent có cả `content.publish`; `human-key`: API key loại `human` cùng quyền `_own`.
async fn app(test: &TestDatabase) -> TestApp {
    let app = TestApp::builder(test)
        .user("ada", ADA, &PUBLISHER)
        .user("eve", EVE, &PUBLISHER)
        // Chủ của các key dưới đây, tự đăng nhập: lịch do key hẹn kiểm lại theo quyền của người này.
        .user("owner", OWNER, &PUBLISHER)
        .principal("bot", agent(OWNER, 1, &AGENT_OWN))
        .principal("bot2", agent(OWNER, 2, &AGENT_OWN))
        .principal("pubbot", agent(OWNER, 3, &PUBLISHER))
        .principal(
            "human-key",
            Principal::new(Uuid::from_u128(OWNER), AGENT_OWN.iter().map(|name| (*name).to_owned()))
                .via_api_key(Uuid::from_u128(4)),
        )
        .publish_users()
        .module(crate::module())
        .build()
        .await
        .unwrap();
    crate::tests::idle(app).await
}

pub(crate) async fn send(
    app: &TestApp,
    method: &str,
    token: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let uri = format!("/api/v1/content{uri}");
    let request = match method {
        "GET" => app.get(&uri),
        "POST" => app.post(&uri),
        "PUT" => app.put(&uri),
        "PATCH" => app.patch(&uri),
        _ => app.delete(&uri),
    };
    let mut request = request.token(token).header("if-match", "*");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// Tạo một bài, trả id.
async fn post(app: &TestApp, token: &str, title: &str) -> String {
    let body = json!({"kind": "post", "locale": "vi", "title": title});
    let (status, made) = send(app, "POST", token, "/entries", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    made["data"]["id"].as_str().unwrap().to_owned()
}

pub(crate) async fn label(app: &TestApp, id: &str) -> Value {
    let (status, state) = send(app, "GET", "ada", &format!("/entries/{id}/ai"), None).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    state["data"].clone()
}

async fn call(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    match client.call_tool(tool(name, args)).await {
        Ok(answer) => {
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        }
        Err(_) => (true, Value::Null),
    }
}

/// Bản đã đăng qua endpoint công khai (không token).
async fn public(app: &TestApp, slug: &str) -> Value {
    let uri = format!("/api/v1/content/public/resolve?locale=vi&path=/bai-viet/{slug}");
    let answer = app.get(&uri).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    answer.json()["data"]["entry"].clone()
}

/// Agent tạo bài: nhãn `ai_generated`; người tạo: `none`. Agent không hạ được nhãn (kể cả của bài nó tạo), nâng được;
/// người có `content.publish` hạ được. API key loại `human` không mang nhãn khi gọi REST.
#[tokio::test]
async fn agent_tao_bai_mang_nhan_va_khong_go_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mine = post(&app, "bot", "Bài của agent").await;
        let human = post(&app, "ada", "Bài của người").await;
        let keyed = post(&app, "human-key", "Bài qua khoá người").await;
        assert_eq!(label(&app, &mine).await["label"], "ai_generated");
        assert_eq!(label(&app, &human).await["label"], "none");
        assert_eq!(label(&app, &keyed).await["label"], "none");

        for down in ["none", "ai_assisted"] {
            let (status, problem) = send(
                &app,
                "PUT",
                "bot",
                &format!("/entries/{mine}/ai"),
                Some(json!({"label": down})),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
            assert_eq!(problem["code"], "content.ai_label_locked");
        }
        // Agent có cả `content.publish` cũng không hạ được.
        let (status, problem) = send(
            &app,
            "PUT",
            "pubbot",
            &format!("/entries/{mine}/ai"),
            Some(json!({"label": "none"})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(problem["code"], "content.ai_label_locked");
        assert_eq!(label(&app, &mine).await["label"], "ai_generated");

        // Người (có `content.publish`) hạ được; có event.
        let (status, state) = send(
            &app,
            "PUT",
            "ada",
            &format!("/entries/{mine}/ai"),
            Some(json!({"label": "none"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!(state["data"]["label"], "none");
        // Nâng: ai sửa được mục là được (agent với bài của nó).
        let (status, state) = send(
            &app,
            "PUT",
            "bot",
            &format!("/entries/{mine}/ai"),
            Some(json!({"label": "ai_assisted"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!(state["data"]["label"], "ai_assisted");
        // Giá trị lạ: lỗi đầu vào.
        let (status, _) =
            send(&app, "PUT", "ada", &format!("/entries/{mine}/ai"), Some(json!({"label": "x"})))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let names = events(&app).await;
        assert_eq!(
            names.iter().filter(|name| *name == "content.entry_ai_label_changed").count(),
            2,
            "{names:?}"
        );
    })
    .await
    .unwrap();
}

/// `content.write_own` / `content.delete_own`: chỉ mục do CHÍNH khoá đó tạo. Sửa / xoá / gửi duyệt mục của người khác
/// (hay của khoá khác cùng tài khoản): 403. Xoá mục của mình đang đăng: 403 (gỡ cần `content.publish`).
#[tokio::test]
async fn quyen_own_chi_voi_muc_cua_minh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mine = post(&app, "bot", "Bài của bot").await;
        let theirs = post(&app, "ada", "Bài của Ada").await;
        let sibling = post(&app, "bot2", "Bài của khoá khác").await;

        let edit = json!({"title": "Sửa"});
        for other in [&theirs, &sibling] {
            let uri = format!("/entries/{other}");
            let (status, problem) = send(&app, "PATCH", "bot", &uri, Some(edit.clone())).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
            assert_eq!(problem["code"], "permission_denied");
            let (status, _) = send(&app, "DELETE", "bot", &uri, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            let (status, _) =
                send(&app, "POST", "bot", &format!("{uri}/request-review"), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            let (status, _) = send(
                &app,
                "PUT",
                "bot",
                &format!("{uri}/ai"),
                Some(json!({"label": "ai_generated"})),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        // Bài của Ada không đổi.
        let (_, read) = send(&app, "GET", "ada", &format!("/entries/{theirs}"), None).await;
        assert_eq!(read["data"]["title"], "Bài của Ada");

        // Mục của mình: sửa được; không đăng được (không có `content.publish`).
        let (status, edited) =
            send(&app, "PATCH", "bot", &format!("/entries/{mine}"), Some(edit.clone())).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        let (status, _) =
            send(&app, "POST", "bot", &format!("/entries/{mine}/publish"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Người đăng bài của bot: bot không xoá được nữa; gỡ xong thì xoá được.
        let (status, _) =
            send(&app, "POST", "ada", &format!("/entries/{mine}/publish"), None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = send(&app, "DELETE", "bot", &format!("/entries/{mine}"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) =
            send(&app, "POST", "ada", &format!("/entries/{mine}/unpublish"), None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = send(&app, "DELETE", "bot", &format!("/entries/{mine}"), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    })
    .await
    .unwrap();
}

/// Cùng luật qua MCP: tool tạo nháp với `content.write_own` mang nhãn `ai_generated` (kể cả khoá loại `human`), sửa
/// mục người khác bị từ chối, tool đăng của agent có `content.publish` bị chặn cho tới khi có người duyệt.
#[tokio::test]
async fn tool_mcp_cung_luat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let theirs = post(&app, "ada", "Bài của Ada").await;
        for token in ["bot", "human-key"] {
            let client = app.mcp(token).await.unwrap();
            let (error, made) = call(
                &client,
                "content.create_draft",
                json!({"kind": "post", "locale": "vi", "title": format!("Nháp {token}")}),
            )
            .await;
            assert!(!error, "{made}");
            let id = made["data"]["id"].as_str().unwrap().to_owned();
            assert_eq!(label(&app, &id).await["label"], "ai_generated", "{token}");
            let (error, problem) = call(
                &client,
                "content.update_entry",
                json!({"id": theirs, "version": "*", "title": "Ghi đè"}),
            )
            .await;
            assert!(error);
            assert_eq!(problem["code"], "permission_denied");
            let (error, problem) = call(
                &client,
                "content.set_ai_label",
                json!({"id": id, "label": "none", "version": "*"}),
            )
            .await;
            assert!(error);
            assert_eq!(problem["code"], "content.ai_label_locked");
        }

        // Người dùng tool (MCP) với quyền đầy đủ: vẫn là agent, không đăng được mục `ai_generated`.
        let ada = app.mcp("ada").await.unwrap();
        let (error, made) = call(
            &ada,
            "content.create_draft",
            json!({"kind": "post", "locale": "vi", "title": "Nháp qua MCP"}),
        )
        .await;
        assert!(!error, "{made}");
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        let (error, problem) =
            call(&ada, "content.publish", json!({"id": id, "version": "*"})).await;
        assert!(error);
        assert_eq!(problem["code"], "content.ai_review_required");
        // Gửi duyệt qua tool, người đăng qua REST.
        let (error, state) = call(&ada, "content.request_review", json!({"id": id})).await;
        assert!(!error, "{state}");
        assert_eq!(state["data"]["review_pending"], true);
        let (status, _) = send(&app, "POST", "ada", &format!("/entries/{id}/publish"), None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Luồng đầy đủ: agent tạo → không đăng được (409) → gửi duyệt (event, danh sách chờ) → người đăng → bản đã đăng mang
/// `ai_generated` + `reviewed`, endpoint công khai trả nhãn và `notice_required`; yêu cầu duyệt xong. Agent sửa tiếp:
/// bản đã đăng giữ nhãn cũ tới khi đăng lại.
#[tokio::test]
async fn gui_duyet_roi_nguoi_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "post", "locale": "vi", "title": "Tin AI", "slug": "tin-ai"});
        let (status, made) = send(&app, "POST", "pubbot", "/entries", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["data"]["id"].as_str().unwrap().to_owned();

        let (status, problem) =
            send(&app, "POST", "pubbot", &format!("/entries/{id}/publish"), None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.ai_review_required");

        // Rút khi chưa gửi: 409.
        let (status, problem) =
            send(&app, "DELETE", "pubbot", &format!("/entries/{id}/request-review"), None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "content.review_not_requested");
        let (status, state) =
            send(&app, "POST", "pubbot", &format!("/entries/{id}/request-review"), None).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!(state["data"]["review_pending"], true);
        assert_eq!(state["data"]["review_requested_by"], Uuid::from_u128(OWNER).to_string());
        // Gửi lại: không đổi gì, không thêm event.
        let (status, _) =
            send(&app, "POST", "pubbot", &format!("/entries/{id}/request-review"), None).await;
        assert_eq!(status, StatusCode::OK);
        let names = events(&app).await;
        assert_eq!(
            names.iter().filter(|name| *name == "content.entry_review_requested").count(),
            1,
            "{names:?}"
        );
        let (status, queue) = send(&app, "GET", "ada", "/reviews", None).await;
        assert_eq!(status, StatusCode::OK, "{queue}");
        assert_eq!(queue["data"].as_array().unwrap().len(), 1);
        assert_eq!(queue["data"][0]["entry_id"], id.as_str());
        assert_eq!(queue["data"][0]["title"], "Tin AI");
        assert_eq!(queue["data"][0]["label"], "ai_generated");

        let (status, published) =
            send(&app, "POST", "ada", &format!("/entries/{id}/publish"), None).await;
        assert_eq!(status, StatusCode::OK, "{published}");
        let state = label(&app, &id).await;
        assert_eq!(state["review_pending"], false);
        assert_eq!(state["review_requested_at"], Value::Null);
        let (_, queue) = send(&app, "GET", "ada", "/reviews", None).await;
        assert_eq!(queue["data"], json!([]));

        let shown = public(&app, "tin-ai").await;
        assert_eq!(
            shown["ai"],
            json!({"label": "ai_generated", "reviewed": true, "notice_required": true})
        );
        let list = app.get("/api/v1/content/public/entries?locale=vi").send().await.unwrap();
        assert_eq!(list.json()["data"][0]["ai"]["label"], "ai_generated");

        // Bài đang đăng, bản nháp không có gì mới: không có gì để duyệt.
        let (status, problem) =
            send(&app, "POST", "pubbot", &format!("/entries/{id}/request-review"), None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "content.nothing_to_review");

        // Bài của người: người đăng thì không nhãn, không "duyệt AI".
        let body =
            json!({"kind": "post", "locale": "vi", "title": "Tin người", "slug": "tin-nguoi"});
        let (_, made) = send(&app, "POST", "ada", "/entries", Some(body)).await;
        let human = made["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) =
            send(&app, "POST", "ada", &format!("/entries/{human}/publish"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            public(&app, "tin-nguoi").await["ai"],
            json!({"label": null, "reviewed": false, "notice_required": false})
        );
        // Agent (có `content.write`) sửa bài người: nhãn bản nháp lên `ai_generated`, bản đã đăng giữ nhãn cũ; agent
        // không đăng lại được; người đăng lại thì bản đã đăng mang nhãn.
        let (status, _) = send(
            &app,
            "PATCH",
            "pubbot",
            &format!("/entries/{human}"),
            Some(json!({"excerpt": "Agent viết lại."})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(label(&app, &human).await["label"], "ai_generated");
        assert_eq!(public(&app, "tin-nguoi").await["ai"]["label"], Value::Null);
        let (status, _) =
            send(&app, "POST", "pubbot", &format!("/entries/{human}/publish"), None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, _) =
            send(&app, "POST", "ada", &format!("/entries/{human}/publish"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(public(&app, "tin-nguoi").await["ai"]["label"], "ai_generated");

        // Nhãn `ai_assisted`: agent đăng được (không cần người duyệt), bản đã đăng không `reviewed`.
        let body =
            json!({"kind": "post", "locale": "vi", "title": "Tin hỗ trợ", "slug": "tin-ho-tro"});
        let (_, made) = send(&app, "POST", "ada", "/entries", Some(body)).await;
        let assisted = made["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) = send(
            &app,
            "PUT",
            "ada",
            &format!("/entries/{assisted}/ai"),
            Some(json!({"label": "ai_assisted"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) =
            send(&app, "POST", "pubbot", &format!("/entries/{assisted}/publish"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            public(&app, "tin-ho-tro").await["ai"],
            json!({"label": "ai_assisted", "reviewed": false, "notice_required": false})
        );
    })
    .await
    .unwrap();
}

/// Hai người duyệt cùng đăng một bài chờ duyệt từ cùng một phiên bản: đúng một người thành công, người kia 412; một
/// event đăng; yêu cầu duyệt xong.
#[tokio::test]
async fn hai_nguoi_duyet_cung_luc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let id = post(&app, "bot", "Bài chờ duyệt").await;
        let (status, _) =
            send(&app, "POST", "bot", &format!("/entries/{id}/request-review"), None).await;
        assert_eq!(status, StatusCode::OK);
        let (_, read) = send(&app, "GET", "ada", &format!("/entries/{id}"), None).await;
        let etag = format!("\"{}\"", read["data"]["version"].as_str().unwrap());
        let publish = |token: &'static str| {
            let app = app.clone();
            let etag = etag.clone();
            let uri = format!("/api/v1/content/entries/{id}/publish");
            async move {
                app.post(&uri)
                    .token(token)
                    .header("if-match", &etag)
                    .send()
                    .await
                    .unwrap()
                    .status_code()
            }
        };
        let (first, second) = tokio::join!(publish("ada"), publish("eve"));
        let mut statuses = [first, second];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::PRECONDITION_FAILED]);
        let names = events(&app).await;
        assert_eq!(names.iter().filter(|name| *name == "content.entry_published").count(), 1);
        assert_eq!(label(&app, &id).await["review_pending"], false);
    })
    .await
    .unwrap();
}

/// Bản dịch giữ nhãn của mục gốc; xoá mục xoá dòng nhãn; tài khoản bị xoá thì bỏ dấu người gửi duyệt.
#[tokio::test]
async fn ban_dich_giu_nhan_va_xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let source = post(&app, "bot", "Bài gốc").await;
        let (status, made) = send(
            &app,
            "POST",
            "ada",
            &format!("/entries/{source}/translations"),
            Some(json!({"locale": "en", "title": "Source post"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let translated = made["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(label(&app, &translated).await["label"], "ai_generated");

        let (status, _) =
            send(&app, "POST", "ada", &format!("/entries/{translated}/request-review"), None).await;
        assert_eq!(status, StatusCode::OK);
        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(ADA)}}),
        );
        crate::people::People::offline().handle(&deleted).await.unwrap();
        let state = label(&app, &translated).await;
        assert_eq!(state["review_pending"], true);
        assert_eq!(state["review_requested_by"], Value::Null);

        let (status, _) =
            send(&app, "DELETE", "eve", &format!("/entries/{translated}"), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) =
            send(&app, "GET", "eve", &format!("/entries/{translated}/ai"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, queue) = send(&app, "GET", "eve", "/reviews", None).await;
        assert_eq!(queue["data"], json!([]));
    })
    .await
    .unwrap();
}

/// Hai khách: agent của khách này không thấy, không sửa, không gửi duyệt được mục của khách kia; danh sách chờ duyệt
/// tách theo khách.
#[tokio::test]
async fn khach_khong_thay_nhan_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .principal_in("shared", "bot-shared", agent(OWNER, 1, &AGENT_OWN))
            .principal_in("own", "bot-own", agent(OWNER, 1, &AGENT_OWN))
            // `leak_check` gọi mọi route đọc: API key bị giới hạn tốc độ, nên dò bằng người cùng tài khoản.
            .user_in("shared", "ada-shared", OWNER, &PUBLISHER)
            .user_in("own", "ada-own", OWNER, &PUBLISHER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("bot-shared", "bot-own"), ("bot-own", "bot-shared")] {
            let marker = format!("LEAK-{owner}");
            let id = post(&app, owner, &marker).await;
            let (status, _) =
                send(&app, "POST", owner, &format!("/entries/{id}/request-review"), None).await;
            assert_eq!(status, StatusCode::OK);
            let reader = other.replace("bot", "ada");
            let leaks = leak_check(&app, &reader, &marker, &[("id", id.clone())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            for (method, uri) in [
                ("GET", format!("/entries/{id}/ai")),
                ("POST", format!("/entries/{id}/request-review")),
                ("PATCH", format!("/entries/{id}")),
            ] {
                let body = (method == "PATCH").then(|| json!({"title": "x"}));
                let (status, _) = send(&app, method, other, &uri, body).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
            }
            let (_, queue) = send(&app, "GET", other, "/reviews", None).await;
            assert!(
                queue["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|item| item["entry_id"] != id.as_str()),
                "{queue}"
            );
        }
    })
    .await
    .unwrap();
}

/// Lịch đăng: agent hẹn đăng mục `ai_generated` thì đến giờ lịch hỏng với `content.ai_review_required`; người hẹn thì
/// đăng được và bản đã đăng mang `reviewed`. Lưu trữ rồi khôi phục không bỏ được nhãn.
#[tokio::test]
async fn lich_dang_va_luu_tru_giu_luat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "post", "locale": "vi", "title": "Hẹn", "slug": "hen"});
        let (_, made) = send(&app, "POST", "pubbot", "/entries", Some(body)).await;
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        // Lưu trữ, khôi phục: nhãn còn, agent vẫn không đăng được.
        for action in ["archive", "unarchive"] {
            let (status, _) =
                send(&app, "POST", "pubbot", &format!("/entries/{id}/{action}"), None).await;
            assert_eq!(status, StatusCode::OK, "{action}");
        }
        let (status, problem) =
            send(&app, "POST", "pubbot", &format!("/entries/{id}/archive"), None).await;
        assert_eq!(status, StatusCode::OK, "{problem}");
        let (status, problem) =
            send(&app, "POST", "pubbot", &format!("/entries/{id}/publish"), None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "content.ai_review_required");

        let schedule = |token: &'static str| {
            let uri = format!("/entries/{id}/schedules");
            let at = serde_json::to_value(autoxide_kernel::time::Timestamp::now()).unwrap();
            let app = &app;
            async move {
                send(app, "POST", token, &uri, Some(json!({"action": "publish", "run_at": at})))
                    .await
            }
        };
        let (status, made) = schedule("pubbot").await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        while app.run_jobs().await.unwrap() > 0 {}
        let (_, list) = send(&app, "GET", "ada", &format!("/entries/{id}/schedules"), None).await;
        assert_eq!(list["data"][0]["status"], "failed", "{list}");
        assert_eq!(list["data"][0]["error_code"], "content.ai_review_required");

        let (status, made) = schedule("ada").await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        while app.run_jobs().await.unwrap() > 0 {}
        assert_eq!(
            public(&app, "hen").await["ai"],
            json!({"label": "ai_generated", "reviewed": true, "notice_required": true})
        );
    })
    .await
    .unwrap();
}

/// Agent sửa SEO hay khôi phục phiên bản (REST và MCP) bài của người: nhãn lên `ai_generated`. Agent chỉ có
/// `content.write_own` không làm được việc ngoài phạm vi `_own` (SEO, chuyên mục, tác giả, phiên bản, chuyển trang, bản
/// dịch, đặt trang dưới trang cha) kể cả với mục của mình. Tool xoá với `content.delete_own`: chỉ mục của mình.
#[tokio::test]
async fn sua_seo_khoi_phuc_va_viec_ngoai_own() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // SEO.
        let seo = post(&app, "ada", "Bài SEO").await;
        let (status, answer) = send(
            &app,
            "PUT",
            "pubbot",
            &format!("/entries/{seo}/seo"),
            Some(json!({"meta_title": "Tiêu đề agent"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(label(&app, &seo).await["label"], "ai_generated");

        // Khôi phục phiên bản, qua REST rồi qua MCP (sau khi người hạ nhãn).
        let restored = post(&app, "ada", "Bài phiên bản").await;
        let (_, revisions) =
            send(&app, "GET", "ada", &format!("/entries/{restored}/revisions"), None).await;
        let revision = revisions["data"][0]["id"].as_str().unwrap().to_owned();
        let uri = format!("/entries/{restored}/revisions/{revision}/restore");
        let (status, answer) = send(&app, "POST", "pubbot", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(label(&app, &restored).await["label"], "ai_generated");
        let (status, _) = send(
            &app,
            "PUT",
            "ada",
            &format!("/entries/{restored}/ai"),
            Some(json!({"label": "none"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let ada = app.mcp("ada").await.unwrap();
        let (error, answer) = call(
            &ada,
            "content.restore_revision",
            json!({"id": restored, "revision_id": revision, "version": "*"}),
        )
        .await;
        assert!(!error, "{answer}");
        assert_eq!(label(&app, &restored).await["label"], "ai_generated");

        // Việc ngoài `_own`, trên chính mục của bot.
        let mine = post(&app, "bot", "Bài của bot").await;
        let page = {
            let body = json!({"kind": "page", "locale": "vi", "title": "Trang của Ada"});
            let (_, made) = send(&app, "POST", "ada", "/entries", Some(body)).await;
            made["data"]["id"].as_str().unwrap().to_owned()
        };
        let refused = [
            ("PUT", format!("/entries/{mine}/seo"), Some(json!({"meta_title": "x"}))),
            ("PUT", format!("/entries/{mine}/terms"), Some(json!({"term_ids": []}))),
            ("PUT", format!("/entries/{mine}/authors"), Some(json!({"author_ids": []}))),
            ("POST", format!("/entries/{mine}/revisions"), None),
            ("POST", format!("/entries/{mine}/translations"), Some(json!({"locale": "en"}))),
            ("POST", format!("/entries/{page}/move"), Some(json!({"parent_id": null}))),
            (
                "POST",
                "/entries".to_owned(),
                Some(json!({"kind": "page", "locale": "vi", "title": "Con", "parent_id": page})),
            ),
        ];
        for (method, uri, body) in refused {
            let (status, answer) = send(&app, method, "bot", &uri, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {answer}");
        }

        // Tool xoá với `content.delete_own`.
        let theirs = post(&app, "ada", "Bài của Ada").await;
        let bot = app.mcp("bot").await.unwrap();
        let (error, problem) =
            call(&bot, "content.delete_entry", json!({"id": theirs, "version": "*"})).await;
        assert!(error);
        assert_eq!(problem["code"], "permission_denied");
        let (error, answer) =
            call(&bot, "content.delete_entry", json!({"id": mine, "version": "*"})).await;
        assert!(!error, "{answer}");
        let (status, _) = send(&app, "GET", "ada", &format!("/entries/{mine}"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Agent có `content.publish` đăng một mục không `ai_generated` đang chờ duyệt: đăng được, nhưng yêu cầu vẫn chờ (chỉ
/// người đăng mới xong) và agent không từ chối được yêu cầu của mục người khác; người có `content.publish` thì được.
#[tokio::test]
async fn chi_nguoi_moi_xong_hay_tu_choi_duyet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let theirs = post(&app, "eve", "Bài của Eve").await;
        let (status, _) =
            send(&app, "POST", "eve", &format!("/entries/{theirs}/request-review"), None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) =
            send(&app, "POST", "pubbot", &format!("/entries/{theirs}/publish"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(label(&app, &theirs).await["review_pending"], true);
        // `pubbot` có `content.write` nên rút được như người viết; agent chỉ `_own` thì không.
        let (status, _) =
            send(&app, "DELETE", "bot", &format!("/entries/{theirs}/request-review"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, state) =
            send(&app, "DELETE", "ada", &format!("/entries/{theirs}/request-review"), None).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!(state["data"]["review_pending"], false);
    })
    .await
    .unwrap();
}
