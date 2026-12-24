//! Thông báo gộp (`notice.rs`): đúng nhóm người, một tin cho cả khoảng, không nêu tiêu đề; người tự hẹn mà không đăng được bài người
//! khác; không có `notifications`; khách chỉ đọc. Chạy trên cả SQLite và PostgreSQL.

use std::sync::Arc;

use autoxide_kernel::tenancy::OrgId;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_notifications::api::{Notification, Notifier, Recipient};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{Tree, app_with};
use crate::schedules_tests::{at, later, schedule};
use crate::support_tests::{Entitlements, FakePlan};
use crate::tests::create;

const SECRET: &str = "Tin nội bộ chưa công bố";
/// `writer`: ở nút A, viết và đăng bài của mình; không giữ `content.publish`.
const WRITER: u128 = 0x77;

async fn app(test: &TestDatabase, notifier: &Arc<FakeNotifier>) -> (TestApp, Tree) {
    let notifier = notifier.clone();
    let (app, tree) = app_with(test, |builder| builder.provide::<dyn Notifier>(notifier)).await;
    // Đầu một giờ tròn: mọi việc trong test nằm chắc trong một khoảng.
    app.clock().set(Timestamp::from_utc(2031, 5, 1, 8, 0, 0).unwrap());
    later(&app, 0).await;
    (app, tree)
}

/// Bài nháp ở nút `org`; trả (id, ETag).
async fn draft(app: &TestApp, token: &str, title: &str, org: OrgId) -> (String, String) {
    let body = json!({"kind": "post", "locale": "vi", "title": title, "org_id": org.as_uuid()});
    let (status, made) = create(app, token, body).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let data = &made["data"];
    (data["id"].as_str().unwrap().to_owned(), format!("\"{}\"", data["version"].as_str().unwrap()))
}

async fn review(app: &TestApp, token: &str, id: &str, ask: bool) {
    let uri = format!("/api/v1/content/entries/{id}/request-review");
    let request = if ask { app.post(&uri) } else { app.delete(&uri) };
    let answer = request.token(token).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
}

/// Các nút được báo, đã sắp. Một nút: tính cả quyền từ nút trên; nhiều nút: chỉ quyền giao đúng ở từng nút, để người có quyền ở nút trên không nhận một tin cho mỗi nút.
fn units(sent: &[Notification], kind: &str, page: &str) -> Vec<Uuid> {
    let groups = sent.iter().filter(|one| matches!(one.recipient, Recipient::Holders(_))).count();
    let mut units: Vec<Uuid> = sent
        .iter()
        .filter(|one| matches!(one.recipient, Recipient::Holders(_)))
        .map(|one| {
            assert_eq!(one.kind, kind);
            assert_eq!(one.link.as_deref(), Some(page));
            assert_eq!(one.params, json!({}));
            let Recipient::Holders(group) = &one.recipient else { panic!("{one:?}") };
            assert_eq!(group.permission, "content.publish");
            assert_eq!((group.inherited, group.below), (groups == 1, false));
            group.unit
        })
        .collect();
    units.sort_unstable();
    units
}

fn sorted(units: &[OrgId]) -> Vec<Uuid> {
    let mut units: Vec<Uuid> = units.iter().map(|unit| unit.as_uuid()).collect();
    units.sort_unstable();
    units
}

#[tokio::test]
async fn bai_cho_duyet_gop_mot_tin_moi_gio() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let (app, tree) = app(test, &notifier).await;
        assert_eq!(notifier.kinds(), ["content.reviews_waiting", "content.schedules_failed"]);
        let reviews =
            |sent: &[Notification]| units(sent, "content.reviews_waiting", "/content/reviews");
        for n in 0..3 {
            let (id, _) = draft(&app, "north", &format!("{SECRET} {n}"), tree.a1).await;
            review(&app, "north", &id, true).await;
        }
        later(&app, 50).await;
        assert_eq!(notifier.calls().len(), 0, "chờ gộp");
        // Mọi bài ở một nút: một nhóm, đúng người đăng được bài ở nút đó.
        later(&app, 12).await;
        assert_eq!(reviews(&notifier.sent()), sorted(&[tree.a1]));
        assert!(!format!("{:?}", notifier.sent()).contains(SECRET));

        // Giờ sau chỉ báo bài MỚI; bài đã rút trước giờ báo thì không.
        notifier.clear();
        let (south, _) = draft(&app, "south", "Bài B", tree.b).await;
        review(&app, "south", &south, true).await;
        let (gone, _) = draft(&app, "north", "Rút lại", tree.a).await;
        review(&app, "north", &gone, true).await;
        review(&app, "north", &gone, false).await;
        later(&app, 60).await;
        assert_eq!(reviews(&notifier.sent()), sorted(&[tree.b]));

        // Hai nhánh cùng có bài: thêm mọi nút trên chúng, mỗi nút một nhóm. Bài gửi ở giây cuối của giờ vẫn thuộc giờ đó.
        notifier.clear();
        app.clock().set(Timestamp::from_utc(2031, 5, 1, 12, 59, 59).unwrap());
        for (who, unit) in [("north", tree.a1), ("south", tree.b)] {
            let (id, _) = draft(&app, who, "Sát giờ", unit).await;
            review(&app, who, &id, true).await;
        }
        later(&app, 2).await;
        let expected = sorted(&[tree.root, tree.a, tree.a1, tree.b]);
        assert_eq!(reviews(&notifier.sent()), expected);
        later(&app, 120).await;
        assert_eq!(notifier.sent().len(), 4, "không báo lại");

        // Không có gì mới, hay mọi bài đã rút: không gửi.
        notifier.clear();
        later(&app, 180).await;
        review(&app, "north", &gone, true).await;
        review(&app, "north", &gone, false).await;
        later(&app, 180).await;
        assert_eq!(notifier.calls().len(), 0);
    })
    .await
    .unwrap();
}

/// Lịch `publish` của bài `id` sẽ hỏng: bài bị sửa sau khi hẹn.
async fn doomed(app: &TestApp, token: &str, id: &str, etag: &str) {
    let body = json!({"action": "publish", "run_at": at(5)});
    let (status, made) = schedule(app, token, id, Some(etag), body).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    // Đồng hồ của test đứng yên: phiên bản là giờ sửa, nên phải trôi đi một chút thì mới khác.
    app.clock().advance(Duration::from_secs(1));
    let answer = app
        .patch(&format!("/api/v1/content/entries/{id}"))
        .token(token)
        .header("if-match", "*")
        .json(json!({"excerpt": "sửa sau khi hẹn"}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
}

#[tokio::test]
async fn lich_hong_bao_nguoi_dang_va_nguoi_tu_hen() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let mine = notifier.clone();
        // `app_with` tự sinh nút, nên người viết giữ quyền cả khách; thứ cần thử là họ KHÔNG có `content.publish`.
        let own = ["content.read", "content.write", "content.publish_own"];
        let (app, tree) = app_with(test, |builder| {
            builder.user("writer", WRITER, &own).provide::<dyn Notifier>(mine)
        })
        .await;
        app.clock().set(Timestamp::from_utc(2031, 5, 1, 8, 0, 0).unwrap());
        later(&app, 0).await;
        // Hai lịch hỏng của người đăng, hai của người viết: cùng khoảng.
        for (token, title) in [("north", "A1"), ("north", "A2"), ("writer", "W1"), ("writer", "W2")]
        {
            let (id, etag) = draft(&app, token, title, tree.a).await;
            doomed(&app, token, &id, &etag).await;
        }
        later(&app, 6).await;
        assert_eq!(notifier.calls().len(), 0, "chờ gộp");
        later(&app, 6).await;
        let sent = notifier.sent();
        let page = "/content/schedules?status=failed";
        assert_eq!(units(&sent, "content.schedules_failed", page), sorted(&[tree.a]));
        // Người giữ `content.publish` không nhận thêm tin riêng.
        let people: Vec<&Recipient> = sent
            .iter()
            .map(|one| &one.recipient)
            .filter(|to| !matches!(to, Recipient::Holders(_)))
            .collect();
        assert_eq!(people, [&Recipient::User(Uuid::from_u128(WRITER))]);
        assert_eq!(notifier.calls().len(), sent.len());
    })
    .await
    .unwrap();
}

/// Lịch chạy được thì không ai bị làm phiền.
#[tokio::test]
async fn lich_chay_dung_gio_khong_bao() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let (app, tree) = app(test, &notifier).await;
        let (id, etag) = draft(&app, "north", "Đúng giờ", tree.a).await;
        let body = json!({"action": "publish", "run_at": at(5)});
        let (status, _) = schedule(&app, "north", &id, Some(&etag), body).await;
        assert_eq!(status, StatusCode::CREATED);
        later(&app, 60).await;
        assert_eq!(notifier.calls().len(), 0);
    })
    .await
    .unwrap();
}

/// Server không có `notifications`: gửi duyệt và lịch vẫn chạy như thường, job không lỗi.
#[tokio::test]
async fn khong_co_module_thong_bao_van_chay() {
    TestDatabase::run(async |test| {
        let (app, tree) = app_with(test, |builder| builder).await;
        app.clock().set(Timestamp::from_utc(2031, 5, 1, 8, 0, 0).unwrap());
        later(&app, 0).await;
        let (id, etag) = draft(&app, "north", "Không ai báo", tree.a).await;
        review(&app, "north", &id, true).await;
        doomed(&app, "north", &id, &etag).await;
        // Lịch hỏng lúc 8:10, tin gộp tới 8:21; tin về bài chờ duyệt lúc 9:01.
        later(&app, 10).await;
        assert!(later(&app, 130).await >= 2);
        // Job lỗi thì được xếp chạy lại.
        assert_eq!(later(&app, 130).await, 0);
    })
    .await
    .unwrap();
}

/// Gói của khách thành chỉ đọc giữa lúc chờ gộp: bài vẫn đang chờ nên vẫn báo.
#[tokio::test]
async fn khach_chi_doc_van_duoc_bao() {
    TestDatabase::run(async |test| {
        let (notifier, plan) = (Arc::new(FakeNotifier::new()), Arc::new(FakePlan::default()));
        let app = TestApp::builder(test)
            .provide::<dyn Notifier>(notifier.clone())
            .provide::<dyn Entitlements>(plan.clone())
            .tenant("a")
            .domain("a", "a.example.com")
            .user_in("a", "ada", 1, &["content.read", "content.write"])
            .publish_users()
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let send = async |path: &str, body: Value| {
            let uri = format!("/api/v1/content/{path}");
            let request = app.post(&uri).host("a.example.com").token("ada").json(body);
            let answer = request.send().await.unwrap();
            (answer.status_code(), answer.json())
        };
        let new = json!({"kind": "post", "locale": "vi", "title": "Trước khi hết gói"});
        let (status, made) = send("entries", new.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let ask = format!("entries/{}/request-review", made["data"]["id"].as_str().unwrap());
        assert_eq!(send(&ask, json!({})).await.0, StatusCode::OK);
        plan.lock();
        assert_eq!(send("entries", new).await.0, StatusCode::FORBIDDEN);
        later(&app, 70).await;
        assert_eq!(notifier.sent().len(), 1);
    })
    .await
    .unwrap();
}
