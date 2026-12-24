//! Quyền `content.publish_own` (`publish_own.rs`): đăng / gỡ / hẹn lịch mục do chính mình tạo; ai là người tạo khi dịch, chuyển
//! website, gọi bằng khoá API hay MCP; các rào vẫn giữ (phạm vi website, nhãn AI, ẩn vì pháp lý, phiên bản, kiểm lại quyền lúc
//! lịch chạy, trang con, cách ly khách). Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::{ActorKind, Grant, Principal, Scope};
use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{Tree, app_with, call, entry, id, made, publish};
use crate::restrictions_public_tests::restrict;
use crate::schedules_tests::{at, later, stored};

/// Người viết tự đăng bài của mình.
const AUTHOR: [&str; 3] = ["content.read", "content.write", "content.publish_own"];
const WRITER: u128 = 0x3217;

fn person(user: u128, names: &[&str], unit: OrgId) -> Principal {
    let grants = names.iter().map(|name| ((*name).to_owned(), Grant::new(unit, Scope::Subtree)));
    Principal::with_grants(Uuid::from_u128(user), grants)
}

/// Cây của `org_tests` (`north`: mọi quyền ở nhánh A, `south`: ở B) thêm `writer`, `mate` ([`AUTHOR`] ở nhánh A); `key`: khoá
/// API loại người của `writer`; `bot`: khoá agent của `writer`.
async fn app(test: &TestDatabase) -> (TestApp, Tree) {
    let (app, tree) = app_with(test, |builder, _| builder).await;
    let writer = || person(WRITER, &AUTHOR, tree.a);
    app.users().set("writer", writer());
    app.users().set("mate", person(0x3a7e, &AUTHOR, tree.a));
    app.users().set("key", writer().via_api_key(Uuid::from_u128(1)));
    let bot = writer().via_api_key(Uuid::from_u128(2)).with_actor_kind(ActorKind::Agent);
    app.users().set("bot", bot);
    (app, tree)
}

/// Gửi một việc (`publish`, `unpublish`…): mã trạng thái và `code` của lỗi (rỗng khi được).
async fn act(app: &TestApp, who: &str, id: &str, action: &str) -> (u16, String) {
    let (status, body) = call(app, "POST", &format!("/entries/{id}/{action}"), who, None).await;
    (status.as_u16(), body["code"].as_str().unwrap_or_default().to_owned())
}

fn is(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

async fn post(app: &TestApp, who: &str, slug: &str) -> String {
    id(&entry(app, who, None, "post", &format!("Bài {slug}"), slug).await)
}

/// Hẹn `action` sau `minutes` phút: (mã, `code` của lỗi hay id lịch).
async fn plan(app: &TestApp, who: &str, id: &str, action: &str, minutes: i64) -> (u16, String) {
    let body = json!({"action": action, "run_at": at(minutes)});
    let (status, answer) =
        call(app, "POST", &format!("/entries/{id}/schedules"), who, Some(body)).await;
    let said = answer["code"].as_str().or(answer["data"]["id"].as_str()).unwrap_or_default();
    (status.as_u16(), said.to_owned())
}

#[tokio::test]
async fn dang_go_muc_cua_minh() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let draft = entry(&app, "writer", None, "post", "Bài của mình", "cua-minh").await;
        let (mine, old) = (id(&draft), format!("\"{}\"", draft["version"].as_str().unwrap()));
        for action in ["publish", "unpublish", "archive", "unarchive", "publish"] {
            assert_eq!(act(&app, "writer", &mine, action).await, is(200, ""), "{action}");
        }
        // Của người khác cùng website, kể cả khi người đó sửa bài của mình; đọc được nên 403, không phải 404.
        let theirs = post(&app, "north", "cua-bac").await;
        for who in ["writer", "mate"] {
            for action in ["publish", "archive"] {
                assert_eq!(act(&app, who, &theirs, action).await, is(403, "permission_denied"));
            }
            assert_eq!(plan(&app, who, &theirs, "publish", 5).await, is(403, "permission_denied"));
        }
        let edit = Some(json!({"title": "Sửa giúp"}));
        let (status, _) = call(&app, "PATCH", &format!("/entries/{mine}"), "mate", edit).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(act(&app, "mate", &mine, "publish").await, is(403, "permission_denied"));
        assert_eq!(act(&app, "writer", &mine, "publish").await, is(200, ""));
        // Website ngoài phạm vi: như không có.
        let south = post(&app, "south", "cua-nam").await;
        assert_eq!(
            act(&app, "writer", &south, "publish").await,
            is(404, "content.entry_not_found")
        );

        // `If-Match`: thiếu 428, cũ 412; quyền xét trước phiên bản nên người ngoài không dò được.
        let uri = format!("/api/v1/content/entries/{mine}/unpublish");
        let bare = app.post(&uri).token("writer").send().await.unwrap();
        assert_eq!(bare.status_code(), StatusCode::PRECONDITION_REQUIRED);
        for (who, expected) in [("writer", 412), ("mate", 403)] {
            let answer = app.post(&uri).token(who).header("if-match", &old).send().await.unwrap();
            assert_eq!(answer.status_code().as_u16(), expected, "{who}: {}", answer.text());
        }

        // Không mở thêm việc khác của `content.publish`: đổi thẻ của bài đang đăng, chuyển bài đang đăng sang website khác.
        let terms = Some(json!({"term_ids": []}));
        let (status, _) =
            call(&app, "PUT", &format!("/entries/{mine}/terms"), "writer", terms).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let target = Some(json!({"org_id": tree.a1.as_uuid()}));
        let uri = format!("/entries/{mine}/transfer");
        assert_eq!(
            call(&app, "POST", &uri, "writer", target.clone()).await.0,
            StatusCode::FORBIDDEN
        );

        // Chuyển website không đổi người tạo: tới nút còn trong phạm vi thì vẫn đăng / gỡ được, ra ngoài thì không.
        let (status, moved) = call(&app, "POST", &uri, "north", target).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(act(&app, "writer", &mine, "unpublish").await, is(200, ""));
        let out = Some(json!({"org_id": tree.b.as_uuid()}));
        let (status, moved) = call(&app, "POST", &uri, "boss", out).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(act(&app, "writer", &mine, "publish").await, is(404, "content.entry_not_found"));
    })
    .await
    .unwrap();
}

/// Bản dịch thuộc người tạo bản dịch; khoá API, phiên đăng nhập và MCP của cùng một tài khoản là ba "người tạo" khác nhau.
#[tokio::test]
async fn ai_la_nguoi_tao() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let translate = async |who: &str, source: &str, slug: &str| {
            let body = json!({"locale": "en", "title": slug, "slug": slug});
            id(&made(&app, &format!("/entries/{source}/translations"), who, body).await)
        };
        let original = post(&app, "north", "goc").await;
        let mine = translate("writer", &original, "my-translation").await;
        assert_eq!(act(&app, "writer", &mine, "publish").await, is(200, ""));
        assert_eq!(act(&app, "writer", &original, "publish").await, is(403, "permission_denied"));
        let written = post(&app, "writer", "cua-minh").await;
        let theirs = translate("mate", &written, "their-translation").await;
        assert_eq!(act(&app, "writer", &theirs, "publish").await, is(403, "permission_denied"));
        assert_eq!(act(&app, "mate", &theirs, "publish").await, is(200, ""));

        let keyed = post(&app, "key", "qua-khoa").await;
        for (who, entry) in [("writer", &keyed), ("key", &written)] {
            assert_eq!(
                act(&app, who, entry, "publish").await,
                is(403, "permission_denied"),
                "{who}"
            );
        }
        assert_eq!(act(&app, "key", &keyed, "publish").await, is(200, ""));

        // MCP: bài của người đăng nhập không phải của agent; bài agent tạo mang nhãn AI nên phải có người duyệt.
        let client = app.mcp("writer").await.unwrap();
        let run = async |name: &str, args: Value| {
            let answer = client.call_tool(tool(name, args)).await.unwrap();
            answer.structured_content.unwrap_or(Value::Null)
        };
        let refused = run("content.publish", json!({"id": written, "version": "*"})).await;
        assert_eq!(refused["code"], "permission_denied", "{refused}");
        let draft = json!({"kind": "post", "locale": "vi", "title": "Qua MCP"});
        let draft = id(&run("content.create_draft", draft).await["data"]);
        let blocked = run("content.publish", json!({"id": draft, "version": "*"})).await;
        assert_eq!(blocked["code"], "content.ai_review_required", "{blocked}");
        // Một người có `content.publish` hạ nhãn (chịu trách nhiệm) thì tool đăng, hẹn, huỷ được bài nó tạo.
        let lower = Some(json!({"label": "ai_assisted"}));
        let (status, _) = call(&app, "PUT", &format!("/entries/{draft}/ai"), "north", lower).await;
        assert_eq!(status, StatusCode::OK);
        let when = json!({"id": draft, "action": "publish", "run_at": at(30), "version": "*"});
        let planned = run("content.schedule_entry", when).await;
        let gone = json!({"id": draft, "schedule_id": planned["data"]["id"]});
        let gone = run("content.cancel_schedule", gone).await;
        assert_eq!(gone["data"]["status"], "canceled", "{planned} {gone}");
        let done = run("content.publish", json!({"id": draft, "version": "*"})).await;
        assert_eq!(done["data"]["status"], "published", "{done}");
        // Người chỉ đọc không thấy tool.
        let reader = app.mcp("unit").await.unwrap();
        assert!(
            reader
                .call_tool(tool("content.publish", json!({"id": draft, "version": "*"})))
                .await
                .map_or(true, |answer| answer.is_error == Some(true))
        );
    })
    .await
    .unwrap();
}

/// Nhãn AI: người viết không tự duyệt được bài `ai_generated` của mình (đăng hay hẹn), agent cũng vậy; bài `ai_assisted` tự đăng
/// thì không mang dấu "đã duyệt" và yêu cầu duyệt vẫn chờ. Bài đang bị ẩn vì lý do pháp lý không đăng lại được.
#[tokio::test]
async fn giu_rao_nhan_ai_va_phap_ly() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mine = post(&app, "writer", "co-ai").await;
        let label = async |label: &str| {
            let body = Some(json!({"label": label}));
            let (status, _) =
                call(&app, "PUT", &format!("/entries/{mine}/ai"), "writer", body).await;
            status.as_u16()
        };
        let shown = async || {
            let uri = "/api/v1/content/public/resolve?locale=vi&path=/bai-viet/co-ai";
            app.get(uri).send().await.unwrap().json()["data"]["entry"]["ai"]["reviewed"].clone()
        };
        assert_eq!(label("ai_assisted").await, 200);
        assert_eq!(act(&app, "writer", &mine, "request-review").await, is(200, ""));
        assert_eq!(act(&app, "writer", &mine, "publish").await, is(200, ""));
        assert_eq!(shown().await, json!(false));
        let (_, state) = call(&app, "GET", &format!("/entries/{mine}/ai"), "writer", None).await;
        assert_eq!(state["data"]["review_pending"], true, "{state}");
        assert_eq!(act(&app, "north", &mine, "publish").await, is(200, ""));
        assert_eq!(shown().await, json!(true));

        assert_eq!(label("ai_generated").await, 200);
        let review = is(409, "content.ai_review_required");
        assert_eq!(act(&app, "writer", &mine, "publish").await, review);
        assert_eq!(plan(&app, "writer", &mine, "publish", 5).await, review);
        assert_eq!(label("none").await, 403, "không tự hạ nhãn để lách");
        assert_eq!(act(&app, "north", &mine, "publish").await, is(200, ""));
        assert_eq!(act(&app, "writer", &mine, "unpublish").await, is(200, ""), "gỡ thì được");
        let made_by_bot = post(&app, "bot", "cua-bot").await;
        assert_eq!(act(&app, "bot", &made_by_bot, "publish").await, review);

        let hidden = post(&app, "writer", "bi-an").await;
        assert_eq!(act(&app, "writer", &hidden, "publish").await, is(200, ""));
        restrict(&app, "boss", &hidden).await;
        let restricted = is(409, "content.entry_restricted");
        assert_eq!(act(&app, "writer", &hidden, "publish").await, restricted);
        assert_eq!(plan(&app, "writer", &hidden, "publish", 5).await, restricted);
        assert_eq!(act(&app, "writer", &hidden, "unpublish").await, is(200, ""));
        assert_eq!(act(&app, "writer", &hidden, "publish").await, restricted);
    })
    .await
    .unwrap();
}

/// Lịch do người viết hẹn: chạy được khi họ còn quyền; quyền bị rút, thu về website khác, hay bài thành `ai_generated` thì hỏng.
#[tokio::test]
async fn lich_kiem_lai_quyen_luc_chay() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let tenant = app.default_tenant();
        let mut plans = Vec::new();
        for slug in ["chay", "rut", "huy"] {
            let entry = post(&app, "writer", slug).await;
            let (status, schedule) = plan(&app, "writer", &entry, "publish", 30).await;
            assert_eq!(status, 201, "{schedule}");
            plans.push((entry, schedule));
        }
        let cancel = async |who: &str| {
            let (entry, schedule) = &plans[2];
            act(&app, who, entry, &format!("schedules/{schedule}/cancel")).await
        };
        assert_eq!(cancel("mate").await, is(403, "permission_denied"));
        assert_eq!(cancel("writer").await, is(200, ""));
        // Hai lịch còn lại: cái đầu chạy lúc còn quyền, cái sau hẹn lại xa hơn rồi quyền bị rút.
        let (entry, schedule) = &plans[1];
        let sooner = act(&app, "writer", entry, &format!("schedules/{schedule}/cancel")).await;
        assert_eq!(sooner, is(200, ""));
        let (_, late) = plan(&app, "writer", entry, "publish", 90).await;
        later(&app, 31).await;
        assert_eq!(stored(&tenant, &plans[0].1).await.status, "done");
        assert_eq!(act(&app, "writer", &plans[0].0, "unpublish").await, is(200, ""));

        let lost = |principal: Principal| app.users().set("writer", principal);
        lost(person(WRITER, &["content.read", "content.write"], tree.a));
        later(&app, 60).await;
        let failed = stored(&tenant, &late).await;
        assert_eq!(
            (failed.status.as_str(), failed.error_code.as_deref()),
            ("failed", Some("permission_revoked"))
        );

        // Còn quyền, nhưng chỉ ở website khác.
        lost(person(WRITER, &AUTHOR, tree.a));
        let (_, elsewhere) = plan(&app, "writer", entry, "publish", 30).await;
        lost(person(WRITER, &AUTHOR, tree.b));
        later(&app, 31).await;
        let failed = stored(&tenant, &elsewhere).await;
        assert_eq!(
            (failed.status.as_str(), failed.error_code.as_deref()),
            ("failed", Some("permission_revoked"))
        );
        assert_eq!(
            act(&app, "north", entry, "archive").await,
            is(200, ""),
            "chưa từng lên website"
        );
    })
    .await
    .unwrap();
}

/// Trang: đăng lại với slug mới làm địa chỉ đang đăng của trang con đổi theo thì cần `content.publish`; không có trang con đang
/// đăng, hay giữ slug, thì người viết tự đăng được.
#[tokio::test]
async fn khong_doi_dia_chi_trang_con() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let page = id(&entry(&app, "writer", Some(tree.a), "page", "Cha", "cha").await);
        assert_eq!(act(&app, "writer", &page, "publish").await, is(200, ""));
        let body = json!({"kind": "page", "locale": "vi", "title": "Con", "slug": "con", "parent_id": page});
        let child = id(&made(&app, "/entries", "north", body).await);
        let rename = async |slug: &str| {
            let (status, body) =
                call(&app, "PATCH", &format!("/entries/{page}"), "writer", Some(json!({"slug": slug}))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        };
        rename("cha-2").await;
        assert_eq!(act(&app, "writer", &page, "publish").await, is(200, ""));
        publish(&app, "north", &child).await;
        rename("cha-3").await;
        let moves = is(403, "content.publish_own_moves_subpages");
        assert_eq!(act(&app, "writer", &page, "publish").await, moves);
        let (_, planned) = plan(&app, "writer", &page, "publish", 5).await;
        later(&app, 6).await;
        let failed = stored(&app.default_tenant(), &planned).await;
        assert_eq!(failed.error_code.as_deref(), Some("content.publish_own_moves_subpages"));
        let live = app.get("/api/v1/content/public/resolve?locale=vi&path=/cha-2/con").send().await.unwrap();
        assert_eq!(live.json()["data"]["result"], "entry", "không đổi gì: {}", live.text());
        rename("cha-2").await;
        assert_eq!(act(&app, "writer", &page, "publish").await, is(200, ""));
        rename("cha-4").await;
        publish(&app, "north", &page).await;
    })
    .await
    .unwrap();
}

/// Cùng một tài khoản ở hai khách: bài của khách này không đăng được từ khách kia.
#[tokio::test]
async fn khach_khong_dang_bai_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "one", WRITER, &AUTHOR)
            .user_in("own", "two", WRITER, &AUTHOR)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("one", "two"), ("two", "one")] {
            let marker = format!("LEAK-{owner}");
            let entry = id(&entry(&app, owner, None, "post", &marker, owner).await);
            for action in ["publish", "unpublish", "archive"] {
                let hidden = is(404, "content.entry_not_found");
                assert_eq!(act(&app, other, &entry, action).await, hidden, "{action}");
            }
            assert_eq!(plan(&app, other, &entry, "publish", 5).await.0, 404);
            assert_eq!(act(&app, owner, &entry, "publish").await, is(200, ""));
            let leaks = leak_check(&app, other, &marker, &[("id", entry)]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
        }
    })
    .await
    .unwrap();
}

/// Website đặt bài viết ngay ở gốc: trang và bài viết chung địa chỉ mà trang thắng, nên trang của người viết không được đăng đè
/// lên bài đang đăng của người khác (như gỡ bài đó xuống); người có `content.publish` thì được.
#[tokio::test]
async fn trang_cua_minh_khong_che_bai_cua_nguoi_khac() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid(), "post_prefix": "/"}});
        crate::org_public_tests::set(&app, "content.sites", &sites.to_string()).await;
        let theirs = post(&app, "north", "chung").await;
        assert_eq!(act(&app, "north", &theirs, "publish").await, is(200, ""));
        let page = id(&entry(&app, "writer", None, "page", "Chung", "chung").await);
        let shown = async || {
            let uri = "/api/v1/content/public/resolve?locale=vi&path=/chung&site=a";
            app.get(uri).send().await.unwrap().json()["data"]["entry"]["kind"].clone()
        };
        assert_eq!(
            act(&app, "writer", &page, "publish").await,
            is(403, "content.publish_own_hides_post")
        );
        assert_eq!(shown().await, "post");
        assert_eq!(act(&app, "north", &page, "publish").await, is(200, ""));
        assert_eq!(shown().await, "page");
        // Đăng lại trang đã ở đó, hay trang ở địa chỉ không ai dùng, thì được.
        assert_eq!(act(&app, "writer", &page, "publish").await, is(200, ""));
        let free = id(&entry(&app, "writer", None, "page", "Riêng", "rieng").await);
        assert_eq!(act(&app, "writer", &free, "publish").await, is(200, ""));
    })
    .await
    .unwrap();
}
