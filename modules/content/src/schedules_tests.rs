//! Test lịch đăng / gỡ: hẹn qua REST / MCP, quyền và đầu vào, ghim phiên bản, lỗi giữ mã, việc tay huỷ lịch, xoá bài /
//! tài khoản, cách ly khách. Phần chạy đồng thời và kiểm lại quyền ở `schedules_run_tests.rs`. Chạy trên cả SQLite và
//! PostgreSQL như `tests.rs`.
//!
//! "Đến giờ" là vặn đồng hồ của test (`TestClock::advance`) rồi chạy hàng đợi job thật.

use std::sync::Arc;

use autoxide_kernel::access::{AccessPath, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::Entry;
use crate::revisions::Revision;
use crate::schedules::{self, Schedule, ScheduleAction};
use crate::service::EntryService;
use crate::tests::create;

pub(crate) const PUBLISHER: [&str; 5] =
    ["content.read", "content.write", "content.delete", "content.publish", "content.manage"];
pub(crate) const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;

/// `ada` có mọi quyền; `cam` đọc và viết (không đăng); `bob` chỉ đọc.
pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    let app = TestApp::builder(test)
        .user("ada", ADA, &PUBLISHER)
        .user("bob", BOB, &["content.read"])
        .user("cam", CAM, &["content.read", "content.write"])
        .publish_users()
        .module(crate::module())
        .build()
        .await
        .unwrap();
    crate::tests::idle(app).await
}

/// Service dựng ngoài module, để gọi thẳng phần chạy lịch (hai worker cùng lúc…); kiểm lại quyền theo người dùng giả của
/// `app` như job thật.
pub(crate) fn service(app: &TestApp) -> Arc<EntryService> {
    let events = crate::events::all()
        .into_iter()
        .chain(crate::publish::events())
        .chain(schedules::events())
        .chain(crate::redirects::events());
    let service = EntryService::new(Outbox::standalone("content", events));
    Arc::new(service.with_recheck(crate::support_tests::recheck(app)))
}

pub(crate) fn ada() -> Principal {
    Principal::new(Uuid::from_u128(ADA), PUBLISHER.map(str::to_owned))
}

pub(crate) fn uuid(value: &str) -> Uuid {
    Uuid::parse_str(value).unwrap()
}

/// Giờ cách bây giờ `minutes` phút (âm: đã qua), dạng JSON.
pub(crate) fn at(minutes: i64) -> Value {
    let now = Timestamp::now();
    let time = if minutes >= 0 {
        now + Duration::from_mins(minutes)
    } else {
        now - Duration::from_mins(-minutes)
    };
    serde_json::to_value(time).unwrap()
}

/// Tạo bài nháp, trả (id, ETag).
pub(crate) async fn new_post(app: &TestApp, token: &str, title: &str) -> (String, String) {
    let body = json!({"kind": "post", "locale": "vi", "title": title});
    let (status, created) = create(app, token, body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let data = &created["data"];
    (data["id"].as_str().unwrap().to_owned(), format!("\"{}\"", data["version"].as_str().unwrap()))
}

/// Hẹn lịch qua REST; `etag` `None`: không gửi `If-Match`. Trả (mã, thân).
pub(crate) async fn schedule(
    app: &TestApp,
    token: &str,
    id: &str,
    etag: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut request =
        app.post(&format!("/api/v1/content/entries/{id}/schedules")).token(token).json(body);
    if let Some(etag) = etag {
        request = request.header("if-match", etag);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// Hẹn lịch phải thành công; trả id lịch.
pub(crate) async fn schedule_ok(
    app: &TestApp,
    id: &str,
    etag: &str,
    action: &str,
    minutes: i64,
) -> String {
    let body = json!({"action": action, "run_at": at(minutes)});
    let (status, created) = schedule(app, "ada", id, Some(etag), body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["data"]["status"], "pending");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// `POST …/entries/{id}/<action>` (đăng, gỡ…) với `If-Match`, trả (mã, thân, ETag mới).
async fn act(app: &TestApp, id: &str, action: &str, etag: &str) -> (StatusCode, Value, String) {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/{action}"))
        .token("ada")
        .header("if-match", etag)
        .send()
        .await
        .unwrap();
    let etag = answer.header("etag").to_owned();
    (answer.status_code(), answer.json(), etag)
}

pub(crate) async fn entry(tenant: &TenantContext, id: &str) -> Entry {
    tenant
        .db()
        .read_latest()
        .find::<Entry>()
        .filter(Entry::ID.eq(uuid(id)))
        .one()
        .await
        .unwrap()
        .unwrap()
}

pub(crate) async fn stored(tenant: &TenantContext, id: &str) -> Schedule {
    let read = tenant.db().read_latest();
    read.find::<Schedule>().filter(Schedule::ID.eq(uuid(id))).one().await.unwrap().unwrap()
}

/// Số bản `published` của mục: mỗi lần đăng thật lưu đúng một bản.
pub(crate) async fn publications(tenant: &TenantContext, id: &str) -> usize {
    let read = tenant.db().read_latest();
    let rows = read.find::<Revision>().filter(Revision::ENTRY_ID.eq(uuid(id))).all().await.unwrap();
    rows.iter().filter(|row| row.reason == "published").count()
}

/// Đồng hồ của test đi thêm `minutes` phút, rồi chạy mọi job đến hạn; trả số job đã chạy.
pub(crate) async fn later(app: &TestApp, minutes: i64) -> usize {
    app.clock().advance(Duration::from_mins(minutes));
    // Mỗi lượt worker của test lấy một job; job hỏng được core lùi giờ thử lại nên vòng này luôn dừng.
    let mut ran = 0;
    loop {
        match app.run_jobs().await.unwrap() {
            0 => return ran,
            more => ran += more,
        }
    }
}

/// Đến giờ (qua hàng đợi job thật): đăng đúng bản đã duyệt, `published_at` là giờ chạy thật, lịch `done`; rồi lịch gỡ.
/// Lịch còn ở tương lai không chạy.
#[tokio::test]
async fn den_gio_thi_dang_roi_go() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Hẹn giờ").await;
        let publish = schedule_ok(&app, &id, &etag, "publish", 30).await;
        let created = stored(&tenant, &publish).await;
        assert!(created.requested_by.is_some(), "giữ ảnh chụp quyền tới khi chạy");

        // Phút thứ 29: chưa.
        later(&app, 29).await;
        assert_eq!(entry(&tenant, &id).await.status, "draft");
        assert_eq!(stored(&tenant, &publish).await.status, "pending");
        assert!(later(&app, 2).await >= 1);
        let after = entry(&tenant, &id).await;
        assert_eq!(after.status, "published");
        let published_at = after.published_at.unwrap();
        assert!(published_at >= created.run_at, "published_at là giờ chạy thật");
        let ran = stored(&tenant, &publish).await;
        assert_eq!(ran.status, "done");
        assert_eq!(ran.error_code, None);
        assert_eq!(ran.requested_by, None, "bỏ ảnh chụp quyền khi thôi chờ");
        assert!(ran.finished_at.is_some());
        assert_eq!(
            publications(&tenant, &id).await,
            1,
            "đăng qua đúng đường đăng tay: lưu phiên bản"
        );
        let names = crate::tests::events(&app).await;
        assert!(names.contains(&"content.schedule_created".to_owned()));
        assert!(names.contains(&"content.entry_published".to_owned()));

        // Lịch gỡ ở tương lai: hàng đợi chưa chạy nó.
        let etag = autoxide_kernel::version::etag(after.updated_at);
        let unpublish = schedule_ok(&app, &id, &etag, "unpublish", 60).await;
        app.run_jobs().await.unwrap();
        assert_eq!(stored(&tenant, &unpublish).await.status, "pending");
        assert_eq!(entry(&tenant, &id).await.status, "published");
        later(&app, 61).await;
        let after = entry(&tenant, &id).await;
        assert_eq!(after.status, "draft");
        assert_eq!(after.published_at, Some(published_at), "gỡ giữ ngày đăng đầu");
        assert_eq!(stored(&tenant, &unpublish).await.status, "done");
        // Chạy lại (job tới hai lần): không làm gì thêm.
        service(&app).run_schedule(&tenant, uuid(&unpublish)).await.unwrap();
        assert_eq!(entry(&tenant, &id).await.updated_at, after.updated_at);

        // Đọc qua REST.
        let listed = app
            .get(&format!("/api/v1/content/entries/{id}/schedules"))
            .token("bob")
            .send()
            .await
            .unwrap();
        assert_eq!(listed.status_code(), StatusCode::OK);
        assert_eq!(listed.json()["data"][0]["id"], unpublish.as_str());
        assert!(listed.json()["data"][0].get("requested_by").is_none());
        let one = app
            .get(&format!("/api/v1/content/entries/{id}/schedules/{publish}"))
            .token("bob")
            .send()
            .await
            .unwrap();
        assert_eq!(one.json()["data"]["status"], "done");
        let done =
            app.get("/api/v1/content/schedules?status=done").token("bob").send().await.unwrap();
        assert_eq!(done.json()["data"].as_array().unwrap().len(), 2);
        let bad =
            app.get("/api/v1/content/schedules?status=nope").token("bob").send().await.unwrap();
        assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Quyền, `If-Match`, giờ hẹn, việc hợp lệ, một lịch chờ mỗi loại, lịch gỡ cần thứ để gỡ.
#[tokio::test]
async fn quyen_va_kiem_dau_vao() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, etag) = new_post(&app, "ada", "Kiểm").await;
        let body = json!({"action": "publish", "run_at": at(30)});
        let (status, _) = schedule(&app, "cam", &id, Some(&etag), body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "viết bài không đủ để hẹn đăng");
        let (status, _) = schedule(&app, "ada", &id, None, body.clone()).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        let (status, _) =
            schedule(&app, "ada", &id, Some("\"2000-01-01T00:00:00Z\""), body.clone()).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, problem) = schedule(
            &app,
            "ada",
            &id,
            Some(&etag),
            json!({"action": "publish", "run_at": at(-120)}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let (status, _) =
            schedule(&app, "ada", &id, Some(&etag), json!({"action": "delete", "run_at": at(5)}))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, problem) =
            schedule(&app, "ada", &id, Some("*"), json!({"action": "unpublish", "run_at": at(5)}))
                .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "content.not_published");
        let missing = Uuid::now_v7();
        let (status, _) =
            schedule(&app, "ada", &missing.to_string(), Some("*"), body.clone()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let first = schedule_ok(&app, &id, &etag, "publish", 30).await;
        let (status, problem) = schedule(&app, "ada", &id, Some(&etag), body).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "content.schedule_exists");
        // Gỡ sau lịch đăng: được; gỡ trước lịch đăng: không.
        let (status, problem) =
            schedule(&app, "ada", &id, Some("*"), json!({"action": "unpublish", "run_at": at(10)}))
                .await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        schedule_ok(&app, &id, "*", "unpublish", 90).await;

        // Huỷ: cần `content.publish`; huỷ lần hai 409.
        let uri = format!("/api/v1/content/entries/{id}/schedules/{first}/cancel");
        let denied = app.post(&uri).token("cam").send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        let canceled = app.post(&uri).token("ada").send().await.unwrap();
        assert_eq!(canceled.status_code(), StatusCode::OK);
        assert_eq!(canceled.json()["data"]["status"], "canceled");
        assert_eq!(canceled.json()["data"]["error_code"], Value::Null);
        let again = app.post(&uri).token("ada").send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::CONFLICT);
        assert_eq!(again.json()["code"], "content.schedule_not_pending");
        let wrong = format!("/api/v1/content/entries/{id}/schedules/{}/cancel", Uuid::now_v7());
        assert_eq!(
            app.post(&wrong).token("ada").send().await.unwrap().status_code(),
            StatusCode::NOT_FOUND
        );
        // Lịch huỷ thì job tới giờ bỏ qua.
        let tenant = app.default_tenant();
        assert!(later(&app, 31).await >= 1);
        assert_eq!(entry(&tenant, &id).await.status, "draft");
    })
    .await
    .unwrap();
}

/// Bài đổi sau khi hẹn (người chỉ có quyền viết sửa nháp) thì đến giờ không đăng: lịch `failed` với mã rõ ràng.
#[tokio::test]
async fn bai_doi_sau_khi_hen_thi_khong_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Đã duyệt").await;
        let publish = schedule_ok(&app, &id, &etag, "publish", 30).await;
        let answer = app
            .patch(&format!("/api/v1/content/entries/{id}"))
            .token("cam")
            .header("if-match", &etag)
            .json(json!({"title": "Chưa duyệt"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        later(&app, 31).await;
        assert_eq!(entry(&tenant, &id).await.status, "draft");
        let failed = stored(&tenant, &publish).await;
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.error_code.as_deref(), Some("content.schedule_entry_changed"));
        assert!(crate::tests::events(&app).await.contains(&"content.schedule_failed".to_owned()));
    })
    .await
    .unwrap();
}

/// Lỗi lúc chạy (địa chỉ có chuyển hướng tay) giữ mã trong lịch; job không thử lại (hàng đợi trống sau đó).
#[tokio::test]
async fn loi_luc_chay_giu_ma() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (status, page) =
            create(&app, "ada", json!({"kind": "page", "locale": "vi", "title": "Chặn"})).await;
        assert_eq!(status, StatusCode::CREATED, "{page}");
        let id = page["data"]["id"].as_str().unwrap().to_owned();
        let etag = format!("\"{}\"", page["data"]["version"].as_str().unwrap());
        let slug = entry(&tenant, &id).await.slug;
        let redirect = app
            .post("/api/v1/content/redirects")
            .token("ada")
            .json(json!({"from_path": format!("/{slug}"), "to_url": "/khac"}))
            .send()
            .await
            .unwrap();
        assert_eq!(redirect.status_code(), StatusCode::CREATED, "{}", redirect.json());
        let publish = schedule_ok(&app, &id, &etag, "publish", -1).await;
        assert_eq!(app.run_jobs().await.unwrap(), 1);
        let failed = stored(&tenant, &publish).await;
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.error_code.as_deref(), Some("content.path_has_redirect"));
        assert_eq!(failed.requested_by, None);
        assert_eq!(entry(&tenant, &id).await.status, "draft");
        assert_eq!(app.run_jobs().await.unwrap(), 0, "không thử lại lỗi nghiệp vụ");
    })
    .await
    .unwrap();
}

/// Đăng tay huỷ lịch đăng (giữ lịch gỡ); lưu trữ tay huỷ mọi lịch; xoá bài xoá lịch.
#[tokio::test]
async fn lam_tay_huy_lich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Tay").await;
        let publish = schedule_ok(&app, &id, &etag, "publish", 30).await;
        let unpublish = schedule_ok(&app, &id, &etag, "unpublish", 60).await;
        let (status, _, etag) = act(&app, &id, "publish", &etag).await;
        assert_eq!(status, StatusCode::OK);
        let canceled = stored(&tenant, &publish).await;
        assert_eq!(canceled.status, "canceled");
        assert_eq!(canceled.error_code.as_deref(), Some("content.schedule_superseded"));
        assert_eq!(stored(&tenant, &unpublish).await.status, "pending");
        let (status, _, _) = act(&app, &id, "archive", &etag).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(stored(&tenant, &unpublish).await.status, "canceled");
        assert!(crate::tests::events(&app).await.contains(&"content.schedule_canceled".to_owned()));

        let (gone, gone_etag) = new_post(&app, "ada", "Xoá").await;
        let pending = schedule_ok(&app, &gone, &gone_etag, "publish", 30).await;
        let removed = app
            .delete(&format!("/api/v1/content/entries/{gone}"))
            .token("ada")
            .header("if-match", &gone_etag)
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
        let left = tenant
            .db()
            .read_latest()
            .find::<Schedule>()
            .filter(Schedule::ID.eq(uuid(&pending)))
            .one()
            .await
            .unwrap();
        assert_eq!(left, None);
        // Job còn chờ của lịch đã xoá: chạy vô hại.
        service(&app).run_schedule(&tenant, uuid(&pending)).await.unwrap();
    })
    .await
    .unwrap();
}

/// Xoá tài khoản: lịch còn chờ của người đó bị huỷ, mọi lịch bỏ dấu người hẹn (cả khi module tắt).
#[tokio::test]
async fn xoa_tai_khoan_huy_lich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Người hẹn").await;
        let done = schedule_ok(&app, &id, &etag, "publish", -1).await;
        app.run_jobs().await.unwrap();
        let version = entry(&tenant, &id).await.updated_at;
        let etag = autoxide_kernel::version::etag(version);
        let pending = schedule_ok(&app, &id, &etag, "unpublish", 30).await;
        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(ADA)}}),
        );
        crate::people::People::offline().handle(&deleted).await.unwrap();
        let canceled = stored(&tenant, &pending).await;
        assert_eq!(canceled.status, "canceled");
        assert_eq!(canceled.error_code.as_deref(), Some("content.schedule_owner_deleted"));
        assert_eq!(canceled.created_by, None);
        assert_eq!(canceled.requested_by, None);
        assert_eq!(stored(&tenant, &done).await.created_by, None);
        // Chạy hai lần an toàn; job của lịch đã huỷ bỏ qua.
        crate::people::People::offline().handle(&deleted).await.unwrap();
        assert!(later(&app, 31).await >= 1);
        assert_eq!(entry(&tenant, &id).await.status, "published");
    })
    .await
    .unwrap();
}

/// Hai khách: không xem, hẹn, huỷ được lịch của nhau; job chạy đúng khách của nó.
#[tokio::test]
async fn khach_khong_thay_lich_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &PUBLISHER)
            .user_in("own", "token-own", ADA, &PUBLISHER)
            .publish_users()
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("token-shared", "token-own"), ("token-own", "token-shared")] {
            let marker = format!("SCHEDULE-{owner}");
            let (id, etag) = new_post(&app, owner, &marker).await;
            let (status, created) = schedule(
                &app,
                owner,
                &id,
                Some(&etag),
                json!({"action": "publish", "run_at": at(30)}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let schedule_id = created["data"]["id"].as_str().unwrap().to_owned();
            let leaks = leak_check(
                &app,
                other,
                &schedule_id,
                &[("id", id.clone()), ("schedule_id", schedule_id.clone())],
            )
            .await
            .unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let (status, _) = schedule(
                &app,
                other,
                &id,
                Some("*"),
                json!({"action": "publish", "run_at": at(30)}),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let uri = format!("/api/v1/content/entries/{id}/schedules/{schedule_id}/cancel");
            let canceled = app.post(&uri).token(other).send().await.unwrap();
            assert_eq!(canceled.status_code(), StatusCode::NOT_FOUND);
            let all = app.get("/api/v1/content/schedules").token(other).send().await.unwrap();
            assert!(!all.text().contains(&schedule_id));
            let mine = app.get("/api/v1/content/schedules").token(owner).send().await.unwrap();
            assert!(mine.text().contains(&schedule_id));
        }
    })
    .await
    .unwrap();
}

/// Gọi tool, trả (có lỗi không, thân có cấu trúc).
async fn call(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    match client.call_tool(tool(name, args)).await {
        Ok(answer) => {
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        }
        Err(_) => (true, Value::Null),
    }
}

/// Tool MCP: xem (quyền đọc), hẹn và huỷ (quyền đăng, `version` như `If-Match`); cùng service với REST.
#[tokio::test]
async fn tool_mcp_lich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, etag) = new_post(&app, "ada", "MCP").await;
        let version = etag.trim_matches('"').to_owned();
        let bob = app.mcp("bob").await.unwrap();
        let ada = app.mcp("ada").await.unwrap();
        let names: Vec<String> =
            bob.list_all_tools().await.unwrap().iter().map(|t| t.name.to_string()).collect();
        assert!(names.contains(&"content.list_schedules".to_owned()));
        assert!(!names.contains(&"content.schedule_entry".to_owned()));
        assert!(!names.contains(&"content.cancel_schedule".to_owned()));

        let args = json!({"id": id, "action": "publish", "run_at": at(30), "version": "2000-01-01T00:00:00Z"});
        let (error, problem) = call(&ada, "content.schedule_entry", args).await;
        assert!(error);
        assert_eq!(problem["code"], "precondition_failed");
        let args = json!({"id": id, "action": "publish", "run_at": at(30), "version": version});
        let (error, created) = call(&ada, "content.schedule_entry", args).await;
        assert!(!error, "{created}");
        let schedule_id = created["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(created["data"]["entry_version"], version.as_str());
        let (error, page) = call(&bob, "content.list_schedules", json!({"id": id})).await;
        assert!(!error, "{page}");
        assert_eq!(page["data"][0]["id"], schedule_id.as_str());
        let one = json!({"id": id, "schedule_id": schedule_id});
        let (error, read) = call(&bob, "content.get_schedule", one).await;
        assert!(!error, "{read}");
        assert_eq!(read["data"], page["data"][0]);
        for (status, count) in [("pending", 1), ("done", 0)] {
            let (error, all) =
                call(&bob, "content.all_schedules", json!({ "status": status })).await;
            assert!(!error && all["pagination"].is_object(), "{all}");
            assert_eq!(all["data"].as_array().unwrap().len(), count, "{status}");
        }
        let (error, problem) =
            call(&bob, "content.all_schedules", json!({"status": "x"})).await;
        assert!(error && problem["code"] == "validation_failed", "{problem}");
        let (error, canceled) =
            call(&ada, "content.cancel_schedule", json!({"id": id, "schedule_id": schedule_id})).await;
        assert!(!error, "{canceled}");
        assert_eq!(canceled["data"]["status"], "canceled");
    })
    .await
    .unwrap();
}

/// Lối vào tạm (hỗ trợ, uỷ quyền, nhân sự nền tảng) không hẹn được: job chạy sau không kiểm lại được lối vào đó.
#[tokio::test]
async fn loi_vao_tam_khong_hen_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, _) = new_post(&app, "ada", "Hỗ trợ").await;
        let run_at = Timestamp::now() + Duration::from_mins(30);
        let support = ada().with_access(AccessPath::Support(Uuid::now_v7()));
        let delegated = ada().with_access(AccessPath::Delegation(Uuid::now_v7()));
        let staff = ada().operating(TenantId::from_uuid(Uuid::now_v7()));
        for principal in [support, delegated, staff] {
            let error = service(&app)
                .create_schedule(
                    &tenant,
                    &principal,
                    uuid(&id),
                    ScheduleAction::Publish,
                    run_at,
                    None,
                )
                .await
                .unwrap_err();
            assert_eq!(error.code(), "content.schedule_not_allowed");
        }
        let late = Timestamp::now() + Duration::from_days(400);
        let error = service(&app)
            .create_schedule(&tenant, &ada(), uuid(&id), ScheduleAction::Publish, late, None)
            .await
            .unwrap_err();
        assert_eq!(error.kind().status(), 422, "quá một năm");
    })
    .await
    .unwrap();
}
