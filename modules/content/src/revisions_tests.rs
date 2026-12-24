//! Test phiên bản (revision): các lúc lưu, gộp các lần sửa trong 10 phút, khôi phục vào nháp, job dọn giữ N bản, xoá
//! bài / tài khoản, cách ly khách, khôi phục cùng lúc với sửa, tool MCP. Chạy trên cả SQLite và PostgreSQL như
//! `tests.rs`.
//!
//! Test "10 phút" vặn đồng hồ của test (`TestClock::advance`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::revisions::{PruneJob, Revision, Revisions, prune_entry};
use crate::seo::SeoService;
use crate::service::{EntryChanges, EntryService};
use crate::tests::create;

const PUBLISHER: [&str; 4] = ["content.read", "content.write", "content.delete", "content.publish"];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;

/// `ada` có mọi quyền; `cam` đọc và viết (không đăng); `bob` chỉ đọc.
async fn app(test: &TestDatabase) -> TestApp {
    let app = TestApp::builder(test)
        .user("ada", ADA, &PUBLISHER)
        .user("bob", BOB, &["content.read"])
        .user("cam", CAM, &["content.read", "content.write"])
        .module(crate::module())
        .build()
        .await
        .unwrap();
    crate::tests::idle(app).await
}

fn service() -> Arc<EntryService> {
    Arc::new(EntryService::new(outbox()))
}

fn outbox() -> Outbox {
    let events = crate::events::all().into_iter().chain(crate::publish::events());
    Outbox::standalone("content", events.chain(crate::seo::events()))
}

fn uuid(value: &str) -> Uuid {
    Uuid::parse_str(value).unwrap()
}

/// Tạo bài nháp, trả (id, ETag).
async fn new_post(app: &TestApp, title: &str) -> (String, String) {
    let body = json!({"kind": "post", "locale": "vi", "title": title});
    let (status, created) = create(app, "ada", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let data = &created["data"];
    (data["id"].as_str().unwrap().to_owned(), format!("\"{}\"", data["version"].as_str().unwrap()))
}

/// Sửa nháp, trả (mã, thân, ETag mới).
async fn patch(
    app: &TestApp,
    token: &str,
    id: &str,
    etag: &str,
    change: Value,
) -> (StatusCode, Value, String) {
    let answer = app
        .patch(&format!("/api/v1/content/entries/{id}"))
        .token(token)
        .header("if-match", etag)
        .json(change)
        .send()
        .await
        .unwrap();
    let etag = answer.header("etag").to_owned();
    (answer.status_code(), answer.json(), etag)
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

/// Khôi phục bản `revision` của mục `id`; `etag` `None`: không gửi `If-Match`.
async fn restore(
    app: &TestApp,
    token: &str,
    id: &str,
    revision: &str,
    etag: Option<&str>,
) -> (StatusCode, Value, String) {
    let mut request = app
        .post(&format!("/api/v1/content/entries/{id}/revisions/{revision}/restore"))
        .token(token);
    if let Some(etag) = etag {
        request = request.header("if-match", etag);
    }
    let answer = request.send().await.unwrap();
    let etag = answer.header("etag").to_owned();
    (answer.status_code(), answer.json(), etag)
}

/// Lý do của các bản của mục `id`, mới nhất trước (một trang 200).
async fn reasons(app: &TestApp, id: &str) -> Vec<String> {
    let answer = app
        .get(&format!("/api/v1/content/entries/{id}/revisions?limit=200"))
        .token("bob")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    let page = answer.json();
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["reason"].as_str().unwrap().to_owned())
        .collect()
}

/// Các bản của mục `entry` trong database, mới nhất trước.
async fn stored(tenant: &TenantContext, entry: Uuid) -> Vec<Revision> {
    tenant
        .db()
        .read_latest()
        .find::<Revision>()
        .filter(Revision::ENTRY_ID.eq(entry))
        .order_desc(Revision::ID)
        .all()
        .await
        .unwrap()
}

/// Lưu khi tạo, đăng, gỡ, lưu trữ, khi hỏi; khôi phục khỏi lưu trữ và sửa ngay sau đó không lưu thêm. Danh sách mới
/// nhất trước, không có thân bài; xem một bản thì có.
#[tokio::test]
async fn luu_ban_dung_luc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, etag) = new_post(&app, "Bài một").await;
        assert_eq!(reasons(&app, &id).await, ["created"]);

        // Sửa ngay sau khi tạo: gộp vào bản vừa có, không thêm bản.
        let (status, _, etag) =
            patch(&app, "ada", &id, &etag, json!({"title": "Bài một sửa"})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reasons(&app, &id).await, ["created"]);

        let (status, _, etag) = act(&app, &id, "publish", &etag).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, etag) = act(&app, &id, "unpublish", &etag).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, etag) = act(&app, &id, "archive", &etag).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = act(&app, &id, "unarchive", &etag).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reasons(&app, &id).await, ["archived", "unpublished", "published", "created"]);

        // Người chỉ đọc không lưu được; người viết lưu được (không đổi mục).
        let save = format!("/api/v1/content/entries/{id}/revisions");
        let refused = app.post(&save).token("bob").send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
        let before =
            app.get(&format!("/api/v1/content/entries/{id}")).token("bob").send().await.unwrap();
        let saved = app.post(&save).token("cam").send().await.unwrap();
        assert_eq!(saved.status_code(), StatusCode::CREATED, "{}", saved.json());
        let manual = saved.json()["data"].clone();
        assert_eq!(manual["reason"], "manual");
        assert_eq!(manual["title"], "Bài một sửa");
        assert_eq!(manual["created_by"], Uuid::from_u128(CAM).to_string());
        let after =
            app.get(&format!("/api/v1/content/entries/{id}")).token("bob").send().await.unwrap();
        assert_eq!(after.header("etag"), before.header("etag"));

        let page = app.get(&save).token("bob").send().await.unwrap().json();
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0]["id"], manual["id"]);
        assert!(rows.iter().all(|row| row.get("body").is_none()), "danh sách không trả thân bài");
        // `order=asc`: cũ nhất trước.
        let oldest =
            app.get(&format!("{save}?order=asc&limit=1")).token("bob").send().await.unwrap();
        assert_eq!(oldest.json()["data"][0]["reason"], "created");
        assert_eq!(oldest.json()["data"][0]["title"], "Bài một");

        let one = app
            .get(&format!("{save}/{}", manual["id"].as_str().unwrap()))
            .token("bob")
            .send()
            .await
            .unwrap();
        assert_eq!(one.status_code(), StatusCode::OK);
        assert_eq!(one.json()["data"]["body"]["type"], "doc");

        // Bài không có / bản không có.
        let missing = format!("/api/v1/content/entries/{}/revisions", Uuid::now_v7());
        let answer = app.get(&missing).token("bob").send().await.unwrap();
        assert_eq!(answer.json()["code"], "content.entry_not_found");
        let answer = app.post(&missing).token("cam").send().await.unwrap();
        assert_eq!(answer.json()["code"], "content.entry_not_found");
        let answer =
            app.get(&format!("{save}/{}", Uuid::now_v7())).token("bob").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(answer.json()["code"], "content.revision_not_found");
    })
    .await
    .unwrap();
}

/// Sửa khi bản gần nhất đã cũ từ 10 phút: lưu trạng thái TRƯỚC lần sửa (trạng thái sắp bị ghi đè), trừ khi nó đã có
/// bản; tối đa một bản tự động mỗi 10 phút — các lần sửa liên tiếp gộp lại. Chưa tới 10 phút thì không lưu.
#[tokio::test]
async fn sua_tu_dong_luu_sau_10_phut() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "Gốc").await;

        // Trạng thái trước lần sửa trùng bản `created`: không lưu trùng.
        app.clock().advance(Duration::from_mins(11));
        let (_, _, etag) = patch(&app, "ada", &id, &etag, json!({"title": "Một"})).await;
        assert_eq!(reasons(&app, &id).await, ["created"]);
        // Lần sửa sau: "Một" sắp bị ghi đè và chưa có bản → lưu; rồi gộp các lần sửa ngay sau đó.
        let (_, _, etag) = patch(&app, "cam", &id, &etag, json!({"title": "Hai"})).await;
        let (_, _, etag) = patch(&app, "ada", &id, &etag, json!({"title": "Ba"})).await;
        let rows = stored(&tenant, uuid(&id)).await;
        assert_eq!(
            rows.iter().map(|row| row.reason.as_str()).collect::<Vec<_>>(),
            ["auto", "created"]
        );
        assert_eq!(rows[0].title, "Một");
        assert_eq!(rows[0].created_by, Some(Uuid::from_u128(CAM)));

        // Bản gần nhất mới 9 phút: không lưu.
        app.clock().advance(Duration::from_mins(9));
        let (_, _, etag) = patch(&app, "ada", &id, &etag, json!({"title": "Bốn"})).await;
        assert_eq!(stored(&tenant, uuid(&id)).await.len(), 2);

        // 11 phút: lưu trạng thái ngay trước lần sửa (xoá thân bài, tóm tắt) — lần sửa hỏng hoàn tác được.
        app.clock().advance(Duration::from_mins(2));
        let (status, _, _) = patch(&app, "ada", &id, &etag, json!({"excerpt": "Tóm tắt"})).await;
        assert_eq!(status, StatusCode::OK);
        let rows = stored(&tenant, uuid(&id)).await;
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].title.as_str(), rows[0].excerpt.as_str()), ("Bốn", ""));
    })
    .await
    .unwrap();
}

/// Khôi phục chép bản cũ vào NHÁP: bài đang đăng vẫn hiện bản đã đăng, `has_unpublished_changes` bật; cần `If-Match`
/// và quyền viết (không cần quyền đăng); lưu bản `restored` trỏ về bản gốc.
#[tokio::test]
async fn khoi_phuc_vao_nhap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let body = json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "Thân bài gốc ở đây."}]}
        ]});
        let (status, created) = create(
            &app,
            "ada",
            json!({"kind": "post", "locale": "vi", "title": "Gốc", "slug": "goc", "body": body}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let etag = format!("\"{}\"", created["data"]["version"].as_str().unwrap());
        let first = stored(&tenant, uuid(&id)).await[0].id.to_string();
        let (_, _, etag) = patch(
            &app,
            "ada",
            &id,
            &etag,
            json!({"title": "Mới", "slug": "moi", "body": {"type": "doc", "content": []}}),
        )
        .await;
        let (status, _, etag) = act(&app, &id, "publish", &etag).await;
        assert_eq!(status, StatusCode::OK);

        // Thiếu `If-Match`: 428; phiên bản cũ: 412; người chỉ đọc: 403.
        let (status, _, _) = restore(&app, "cam", &id, &first, None).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        let stale = format!("\"{}\"", created["data"]["version"].as_str().unwrap());
        let (status, _, _) = restore(&app, "cam", &id, &first, Some(&stale)).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, _, _) = restore(&app, "bob", &id, &first, Some(&etag)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, restored, new_etag) = restore(&app, "cam", &id, &first, Some(&etag)).await;
        assert_eq!(status, StatusCode::OK, "{restored}");
        let entry = &restored["data"];
        assert_eq!(entry["title"], "Gốc");
        assert_eq!(entry["slug"], "goc");
        assert_eq!(entry["path"], "/goc");
        assert_eq!(entry["body"]["content"][0]["content"][0]["text"], "Thân bài gốc ở đây.");
        assert_eq!(entry["word_count"], 5);
        assert_eq!(entry["status"], "published");
        assert_eq!(entry["has_unpublished_changes"], true);
        assert_ne!(new_etag, etag);

        // Người đọc vẫn thấy bản đã đăng.
        let content = app.api::<dyn crate::api::Content>().unwrap();
        let published = content.published_entries(&tenant, &[uuid(&id)]).await.unwrap();
        assert_eq!((published[0].title.as_str(), published[0].slug.as_str()), ("Mới", "moi"));

        let rows = stored(&tenant, uuid(&id)).await;
        assert_eq!(rows[0].reason, "restored");
        assert_eq!(rows[0].restored_from, Some(uuid(&first)));
        assert_eq!(rows[0].title, "Gốc");
        // Bản nháp trước khi khôi phục trùng bản `published`: không lưu trùng.
        assert_eq!(rows[1].reason, "published");

        // Bản nháp chưa có bản nào bị khôi phục ghi đè: lưu nó trước, nên khôi phục nhầm cũng hoàn tác được.
        let (_, _, etag) =
            patch(&app, "ada", &id, &new_etag, json!({"title": "Nháp chưa lưu"})).await;
        let (status, _, _) = restore(&app, "cam", &id, &first, Some(&etag)).await;
        assert_eq!(status, StatusCode::OK);
        let rows = stored(&tenant, uuid(&id)).await;
        assert_eq!((rows[0].reason.as_str(), rows[1].reason.as_str()), ("restored", "auto"));
        assert_eq!(rows[1].title, "Nháp chưa lưu");

        // Bản của mục khác: như không có.
        let (other, other_etag) = new_post(&app, "Khác").await;
        let (status, problem, _) = restore(&app, "ada", &other, &first, Some(&other_etag)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(problem["code"], "content.revision_not_found");
    })
    .await
    .unwrap();
}

/// Slug của bản cũ nay đã thuộc mục khác: 409, bản nháp không đổi.
#[tokio::test]
async fn khoi_phuc_slug_da_bi_chiem() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "Tên cũ").await;
        let first = stored(&tenant, uuid(&id)).await[0].id.to_string();
        let (_, _, etag) = patch(&app, "ada", &id, &etag, json!({"slug": "ten-moi"})).await;
        let (status, _) =
            create(&app, "ada", json!({"kind": "post", "locale": "vi", "title": "Tên cũ"})).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, problem, _) = restore(&app, "ada", &id, &first, Some(&etag)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.slug_taken");
        assert_eq!(stored(&tenant, uuid(&id)).await.len(), 1, "không lưu bản khi khôi phục hỏng");
    })
    .await
    .unwrap();
}

/// Job dọn giữ N bản mới nhất cộng bản `published` mới nhất; chạy lại không xoá thêm. Cài đặt theo khách thắng cấu
/// hình chung.
#[tokio::test]
async fn job_don_giu_n_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let service = service();
        let ada = Principal::new(Uuid::from_u128(ADA), PUBLISHER.map(str::to_owned));
        let (id, etag) = new_post(&app, "Nhiều bản").await;
        let (status, _, _) = act(&app, &id, "publish", &etag).await;
        assert_eq!(status, StatusCode::OK);
        for _ in 0..20 {
            service.save_revision(&tenant, &ada, uuid(&id)).await.unwrap();
        }
        let all = stored(&tenant, uuid(&id)).await;
        assert_eq!(all.len(), 22);
        let published = all.iter().find(|row| row.reason == "published").unwrap().id;

        assert_eq!(prune_entry(&tenant, uuid(&id), 10).await.unwrap(), 11);
        let kept = stored(&tenant, uuid(&id)).await;
        assert_eq!(kept.len(), 11);
        assert_eq!(kept[..10], all[..10], "giữ 10 bản mới nhất");
        assert_eq!(kept[10].id, published, "và bản đã đăng");
        assert_eq!(prune_entry(&tenant, uuid(&id), 10).await.unwrap(), 0);

        // Qua hàng đợi thật: mặc định giữ 50; mỗi lần lưu khi đã quá 10 bản xếp một job (một job chờ mỗi mục).
        for _ in 0..45 {
            service.save_revision(&tenant, &ada, uuid(&id)).await.unwrap();
        }
        assert_eq!(stored(&tenant, uuid(&id)).await.len(), 56);
        app.run_jobs().await.unwrap();
        let kept = stored(&tenant, uuid(&id)).await;
        assert_eq!(kept.len(), 51);
        assert!(kept.iter().any(|row| row.id == published));
        app.run_jobs().await.unwrap();
        assert_eq!(stored(&tenant, uuid(&id)).await.len(), 51);

        // Cài đặt theo khách.
        let settings = Arc::new(autoxide_testkit::FakeTenantSettings::default());
        let job = PruneJob::new(50, Some(settings.clone()));
        assert_eq!(job.keep_for(&tenant).await.unwrap(), 50);
        settings.set(tenant.id(), "content.revisions_keep", "12");
        assert_eq!(job.keep_for(&tenant).await.unwrap(), 12);
        settings.set(tenant.id(), "content.revisions_keep", "5");
        assert_eq!(job.keep_for(&tenant).await.unwrap(), 50, "ngoài khoảng: dùng cấu hình chung");
        assert_eq!(PruneJob::new(30, None).keep_for(&tenant).await.unwrap(), 30);
    })
    .await
    .unwrap();
}

/// Xoá bài xoá mọi bản của nó; xoá tài khoản bỏ dấu người lưu, nội dung bản ở lại.
#[tokio::test]
async fn xoa_bai_va_xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (gone, etag) = new_post(&app, "Sẽ xoá").await;
        let (kept, _) = new_post(&app, "Ở lại").await;
        let removed = app
            .delete(&format!("/api/v1/content/entries/{gone}"))
            .token("ada")
            .header("if-match", &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
        assert!(stored(&tenant, uuid(&gone)).await.is_empty());
        assert_eq!(stored(&tenant, uuid(&kept)).await.len(), 1);

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(ADA)}}),
        );
        crate::people::People::offline().handle(&deleted).await.unwrap();
        crate::people::People::offline().handle(&deleted).await.unwrap();
        let rows = stored(&tenant, uuid(&kept)).await;
        assert_eq!((rows[0].created_by, rows[0].title.as_str()), (None, "Ở lại"));

        // Module tắt (chế độ ngủ): cùng việc, cho bản `cam` lưu.
        let (status, by_cam) =
            create(&app, "cam", json!({"kind": "post", "locale": "vi", "title": "Của Cam"})).await;
        assert_eq!(status, StatusCode::CREATED);
        let by_cam = uuid(by_cam["data"]["id"].as_str().unwrap());
        assert_eq!(stored(&tenant, by_cam).await[0].created_by, Some(Uuid::from_u128(CAM)));
        let cam_deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(CAM)}}),
        );
        crate::people::People::offline().handle(&cam_deleted).await.unwrap();
        assert_eq!(stored(&tenant, by_cam).await[0].created_by, None);
    })
    .await
    .unwrap();
}

/// Hai khách: không đọc, lưu, khôi phục được bản của nhau; route đọc và tool đọc không lộ gì.
#[tokio::test]
async fn khach_khong_thay_ban_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &PUBLISHER)
            .user_in("own", "token-own", ADA, &PUBLISHER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("token-shared", "token-own"), ("token-own", "token-shared")] {
            let marker = format!("REVISION-{owner}");
            let (status, created) =
                create(&app, owner, json!({"kind": "post", "locale": "vi", "title": marker})).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id = created["data"]["id"].as_str().unwrap().to_owned();
            let saved = app
                .post(&format!("/api/v1/content/entries/{id}/revisions"))
                .token(owner)
                .send()
                .await
                .unwrap();
            assert_eq!(saved.status_code(), StatusCode::CREATED);
            let revision = saved.json()["data"]["id"].as_str().unwrap().to_owned();

            let leaks = leak_check(
                &app,
                other,
                &marker,
                &[("id", id.clone()), ("revision_id", revision.clone())],
            )
            .await
            .unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let answer = app
                .post(&format!("/api/v1/content/entries/{id}/revisions"))
                .token(other)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
            let (status, _, _) = restore(&app, other, &id, &revision, Some("*")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let uri = format!("/api/v1/content/entries/{id}/revisions/{revision}");
            let removed = app.delete(&uri).token(other).send().await.unwrap();
            assert_eq!(removed.status_code(), StatusCode::NOT_FOUND);
            let mine = app
                .get(&format!("/api/v1/content/entries/{id}/revisions/{revision}"))
                .token(owner)
                .send()
                .await
                .unwrap();
            assert_eq!(mine.json()["data"]["title"], marker);
        }
    })
    .await
    .unwrap();
}

/// Khôi phục và sửa cùng lúc, cùng một phiên bản: đúng một lệnh thắng, còn lại 412; số bản `restored` đúng bằng số lần
/// khôi phục thắng (bản lưu đi cùng transaction của thay đổi).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn khoi_phuc_cung_luc_voi_sua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        // Khôi phục đi qua `Revisions` (chữ + SEO + nhãn); sửa qua `EntryService` bên trong nó.
        let seo = Arc::new(SeoService::new(outbox(), None, None));
        let service = Arc::new(Revisions::new(service(), seo));
        let ada = Principal::new(Uuid::from_u128(ADA), PUBLISHER.map(str::to_owned));
        let (id, _) = new_post(&app, "Gốc").await;
        let entry_id = uuid(&id);
        let first = stored(&tenant, entry_id).await[0].id;
        let current = service
            .get(&tenant, &Principal::with_all_permissions(Uuid::nil()), entry_id)
            .await
            .unwrap();
        let attempts: Vec<_> = (0..8)
            .map(|index| {
                let (service, tenant, ada) = (service.clone(), tenant.clone(), ada.clone());
                let expected = Some(current.updated_at);
                tokio::spawn(async move {
                    if index % 2 == 0 {
                        service.restore(&tenant, &ada, entry_id, first, expected).await
                    } else {
                        let changes = EntryChanges {
                            title: Some(format!("Sửa {index}")),
                            ..EntryChanges::default()
                        };
                        service.update(&tenant, &ada, entry_id, changes, expected).await
                    }
                })
            })
            .collect();
        let mut won = Vec::new();
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(after) => won.push(after),
                Err(error) => assert_eq!(error.code(), "precondition_failed"),
            }
        }
        assert_eq!(won.len(), 1, "đúng một lệnh thắng");
        let restored =
            stored(&tenant, entry_id).await.iter().filter(|row| row.reason == "restored").count();
        assert_eq!(restored, usize::from(won[0].title == "Gốc"));
        assert_eq!(
            service
                .get(&tenant, &Principal::with_all_permissions(Uuid::nil()), entry_id)
                .await
                .unwrap(),
            won[0]
        );

        // Với `*` (bỏ kiểm phiên bản): mọi lệnh chạy lần lượt, mỗi lần khôi phục đúng một bản `restored`.
        let attempts: Vec<_> = (0..6)
            .map(|index| {
                let (service, tenant, ada) = (service.clone(), tenant.clone(), ada.clone());
                tokio::spawn(async move {
                    if index % 2 == 0 {
                        service.restore(&tenant, &ada, entry_id, first, None).await
                    } else {
                        let changes = EntryChanges {
                            excerpt: Some(format!("Tóm tắt {index}")),
                            ..EntryChanges::default()
                        };
                        service.update(&tenant, &ada, entry_id, changes, None).await
                    }
                })
            })
            .collect();
        for attempt in attempts {
            attempt.await.unwrap().unwrap();
        }
        let restored_now =
            stored(&tenant, entry_id).await.iter().filter(|row| row.reason == "restored").count();
        assert_eq!(restored_now, restored + 3);
    })
    .await
    .unwrap();
}

/// Qua hàng đợi thật, khách đặt `content.revisions_keep`: job giữ đúng số đó. Giá trị ngoài khoảng bị từ chối.
#[tokio::test]
async fn job_theo_cai_dat_cua_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", ADA, &PUBLISHER)
            .user("root", 0x7007, &["kernel.settings.manage"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let app = crate::tests::idle(app).await;
        let tenant = app.default_tenant();
        let setting = "/api/v1/kernel/settings/content.revisions_keep";
        let refused =
            app.put(setting).token("root").json(json!({"value": "5"})).send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.json());
        let set = app.put(setting).token("root").json(json!({"value": "12"})).send().await.unwrap();
        assert_eq!(set.status_code(), StatusCode::OK, "{}", set.json());

        let service = service();
        let ada = Principal::new(Uuid::from_u128(ADA), PUBLISHER.map(str::to_owned));
        let (id, _) = new_post(&app, "Theo khách").await;
        for _ in 0..19 {
            service.save_revision(&tenant, &ada, uuid(&id)).await.unwrap();
        }
        assert_eq!(stored(&tenant, uuid(&id)).await.len(), 20);
        app.run_jobs().await.unwrap();
        let kept = stored(&tenant, uuid(&id)).await;
        assert_eq!(kept.len(), 12);
        assert!(kept.iter().all(|row| row.reason == "manual"), "giữ các bản mới nhất");
    })
    .await
    .unwrap();
}

/// Xoá một bản: cần `content.delete`; bản không còn trong danh sách, mục không đổi; xoá lại hay bản của mục khác: 404.
#[tokio::test]
async fn xoa_mot_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "Có thông tin cần gỡ").await;
        let (other, _) = new_post(&app, "Bài khác").await;
        let first = stored(&tenant, uuid(&id)).await[0].id.to_string();
        let uri = format!("/api/v1/content/entries/{id}/revisions/{first}");
        for token in ["bob", "cam"] {
            let refused = app.delete(&uri).token(token).send().await.unwrap();
            assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{token}");
        }
        let wrong = format!("/api/v1/content/entries/{other}/revisions/{first}");
        let answer = app.delete(&wrong).token("ada").send().await.unwrap();
        assert_eq!(answer.json()["code"], "content.revision_not_found");

        let removed = app.delete(&uri).token("ada").send().await.unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
        assert!(stored(&tenant, uuid(&id)).await.is_empty());
        let again = app.delete(&uri).token("ada").send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::NOT_FOUND);
        let entry =
            app.get(&format!("/api/v1/content/entries/{id}")).token("bob").send().await.unwrap();
        assert_eq!(format!("\"{}\"", entry.json()["data"]["version"].as_str().unwrap()), etag);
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

/// Tool MCP: đọc danh sách / một bản (quyền đọc), khôi phục (quyền viết, `version` như `If-Match`); cùng kết quả REST.
#[tokio::test]
async fn tool_mcp_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "Gốc").await;
        let first = stored(&tenant, uuid(&id)).await[0].id.to_string();
        let (_, changed, _) = patch(&app, "ada", &id, &etag, json!({"title": "Mới"})).await;
        let version = changed["data"]["version"].as_str().unwrap().to_owned();
        let bob = app.mcp("bob").await.unwrap();
        let cam = app.mcp("cam").await.unwrap();

        let names: Vec<String> =
            bob.list_all_tools().await.unwrap().iter().map(|t| t.name.to_string()).collect();
        assert!(names.contains(&"content.list_revisions".to_owned()));
        assert!(names.contains(&"content.get_revision".to_owned()));
        assert!(!names.contains(&"content.restore_revision".to_owned()));

        let (error, page) =
            call(&bob, "content.list_revisions", json!({"id": id, "limit": 10})).await;
        assert!(!error, "{page}");
        assert_eq!(page["data"][0]["id"], first.as_str());
        assert!(page["data"][0].get("body").is_none());
        let (error, one) =
            call(&bob, "content.get_revision", json!({"id": id, "revision_id": first})).await;
        assert!(!error, "{one}");
        assert_eq!(one["data"]["title"], "Gốc");
        assert_eq!(one["data"]["body"]["type"], "doc");

        let args = json!({"id": id, "revision_id": first, "version": version});
        assert!(call(&bob, "content.restore_revision", args.clone()).await.0);
        let stale = json!({"id": id, "revision_id": first, "version": etag.trim_matches('"')});
        let (error, problem) = call(&cam, "content.restore_revision", stale).await;
        assert!(error);
        assert_eq!(problem["code"], "precondition_failed");
        let empty = json!({"id": id, "revision_id": first, "version": ""});
        assert!(call(&cam, "content.restore_revision", empty).await.0);
        let (error, restored) = call(&cam, "content.restore_revision", args).await;
        assert!(!error, "{restored}");
        assert_eq!(restored["data"]["title"], "Gốc");
        assert_eq!(restored["data"]["status"], "draft");
        assert_ne!(restored["data"]["version"], version.as_str());
    })
    .await
    .unwrap();
}
