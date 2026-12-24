//! Báo việc chờ xử lý: đúng nhóm người, gộp theo khung giờ, việc đã xong thì thôi, không lộ chữ của khách.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_notifications::api::{Notification, Notifier, Recipient};
use serde_json::json;
use uuid::Uuid;

use super::kit::{Entitlements, Plan, SqlQueries as _, deliver};
use super::newsletter::{ADA, Site, with_mailer};
use super::*;
use super::{comments, forms};
use crate::notice::Queue;

/// Giao event và chạy job tới khi hết việc lúc này.
async fn settle(app: &TestApp) {
    loop {
        deliver(app).await;
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
}

/// (loại, quyền, nút) của từng tin, đã xếp. Một tin: gồm cả người có quyền từ nút trên. Nhiều tin: mỗi tin chỉ người được giao ở đúng nút, không thì
/// người ở nút trên nhận một tin cho mỗi nút.
fn told(notifier: &FakeNotifier) -> Vec<(String, String, Uuid)> {
    let alone = notifier.sent().len() == 1;
    let one = |one: Notification| match one.recipient {
        Recipient::Holders(group) => {
            assert!(group.inherited == alone && !group.below && !group.members);
            (one.kind, group.permission, group.unit)
        }
        other => panic!("{other:?}"),
    };
    let mut told: Vec<_> = notifier.sent().into_iter().map(one).collect();
    told.sort();
    told
}

fn expected(kind: &str, permission: &str, units: &[Uuid]) -> Vec<(String, String, Uuid)> {
    let mut all: Vec<_> =
        units.iter().map(|unit| (kind.to_owned(), permission.to_owned(), *unit)).collect();
    all.sort();
    all
}

fn root(app: &TestApp) -> Uuid {
    root_of(app.default_tenant().id()).as_uuid()
}

/// Đúng đầu một khung giờ, để cộng giờ không rơi sang khung khác.
fn start_of_an_hour(app: &TestApp) {
    app.clock().set(Timestamp::parse_rfc3339("2026-12-22T03:00:00Z").unwrap());
}

#[tokio::test]
async fn bai_form_moi_gop_mot_tin_moi_gio() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let north = OrgId::from_uuid(Uuid::now_v7());
        let grants = forms::ALL.map(|name| (name, Scope::Subtree));
        let app = builder(test)
            .user("ada", 0xada, &forms::ALL)
            .member("north", 2, north, &grants)
            .provide::<dyn Notifier>(notifier.clone())
            .build()
            .await
            .unwrap();
        start_of_an_hour(&app);
        // `content` chạy cùng và cũng khai loại của nó.
        let mut kinds = notifier.kinds();
        kinds.retain(|kind| kind.starts_with("engage."));
        assert_eq!(
            kinds,
            ["engage.submissions_waiting", "engage.comments_waiting", "engage.campaigns_stopped"]
        );
        let tenant = app.default_tenant().id();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let top = OrgTree::insert_root(&write, tenant).await.unwrap();
        OrgTree::insert(&write, tenant, north, top, 8).await.unwrap();
        let south = OrgId::from_uuid(Uuid::now_v7());
        for unit in [south, OrgId::from_uuid(Uuid::now_v7())] {
            OrgTree::insert(&write, tenant, unit, top, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let mut body = forms::contact("bac");
        body["org_id"] = json!(north.as_uuid());
        let form = forms::make(&app, body).await;

        for n in 0..3 {
            let mail = format!("bi-mat-{n}@example.com");
            forms::send(&app, "bac", forms::filled("BÍ MẬT", &mail)).await;
        }
        settle(&app).await;
        // Chờ hết khung giờ: chưa báo ai.
        assert_eq!(notifier.calls().len(), 0);
        app.clock().advance(Duration::from_mins(63));
        settle(&app).await;
        let (kind, permission) = ("engage.submissions_waiting", "engage.forms.review");
        // Một nút có việc: một tin, cho đúng những người xử lý được ở nút đó.
        assert_eq!(told(&notifier), expected(kind, permission, &[north.as_uuid()]));
        let text = format!("{:?}", notifier.sent());
        assert!(!text.contains("MẬT") && !text.contains("example.com"), "{text}");

        // Khung sau: có bài mới nhưng đã có người đọc trước giờ báo thì thôi.
        notifier.clear();
        forms::send(&app, "bac", forms::filled("Bình", "binh@example.com")).await;
        let sent = forms::inbox(&app, &forms::id(&form), "").await;
        let uri = format!("/form-submissions/{}", forms::id(&sent[0]));
        let read = forms::call(&app, "ada", "PATCH", &uri, Some(json!({"status": "read"}))).await;
        assert_eq!(read.status_code(), StatusCode::OK);
        app.clock().advance(Duration::from_hours(2));
        settle(&app).await;
        assert_eq!(notifier.calls().len(), 0);

        // Khung sau nữa vẫn báo được. Hai nút cùng có việc: mỗi nút một nhóm, thêm nút gốc trên chúng; nút thứ ba không có gì.
        let mut body = forms::contact("nam");
        body["org_id"] = json!(south.as_uuid());
        forms::make(&app, body).await;
        for key in ["bac", "nam"] {
            forms::send(&app, key, forms::filled("Cam", "cam@example.com")).await;
        }
        settle(&app).await;
        app.clock().advance(Duration::from_hours(2));
        settle(&app).await;
        let units = [north.as_uuid(), south.as_uuid(), top.as_uuid()];
        assert_eq!(told(&notifier), expected(kind, permission, &units));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn binh_luan_cho_duyet_va_bi_bao() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let app = builder(test)
            .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
            .setting("AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT", "1")
            .user("boss", comments::BOSS, &comments::ALL)
            .user("lan", comments::LAN, &[])
            .provide::<dyn Notifier>(notifier.clone())
            .build()
            .await
            .unwrap();
        comments::turn_on(&app, "boss").await;
        start_of_an_hour(&app);
        let entry = comments::published(&app, "boss", "bai", None).await;
        let wanted = expected("engage.comments_waiting", "engage.comments.moderate", &[root(&app)]);
        // Người mới viết lần đầu: chờ duyệt.
        comments::ready(&app, &app.default_tenant(), "lan", comments::LAN, "Lan").await;
        let first = comments::write(&app, "lan", &entry, "BÍ MẬT").await;
        settle(&app).await;
        app.clock().advance(Duration::from_mins(63));
        settle(&app).await;
        assert_eq!(told(&notifier), wanted);
        assert!(!format!("{:?}", notifier.sent()).contains("MẬT"));

        // Đã duyệt, rồi viết thêm: hiện ngay, không có gì phải làm.
        notifier.clear();
        comments::moderate(&app, &first, "approve").await;
        comments::write(&app, "lan", &entry, "Hiện luôn").await;
        app.clock().advance(Duration::from_hours(2));
        settle(&app).await;
        assert_eq!(notifier.calls().len(), 0);

        // Một báo cáo thì bình luận còn hiện, nhưng đã là việc có hạn.
        let status = comments::report(&app, "", "203.0.113.7", &first).await;
        assert!(status.is_success());
        settle(&app).await;
        app.clock().advance(Duration::from_hours(2));
        settle(&app).await;
        assert_eq!(told(&notifier), wanted);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn he_thong_dung_dot_gui_thi_bao_nguoi_bam_dung_thi_khong() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let (builder, mailer) = with_mailer(test);
        let app = builder
            .user("boss", 1, &newsletter::ALL)
            .publish_users()
            .provide::<dyn Notifier>(notifier.clone())
            .build()
            .await
            .unwrap();
        let site = Site::ready(app, mailer).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        // Người tự tạm dừng: không cần ai báo.
        let paused = site.draft(weekly, "Tay").await;
        site.ok(paused, "send").await;
        site.ok(paused, "pause").await;
        settle(&site.app).await;
        site.app.clock().advance(Duration::from_mins(30));
        settle(&site.app).await;
        assert_eq!(notifier.calls().len(), 0);

        // Tới giờ hẹn mà thiếu thông tin người gửi: hệ thống không gửi.
        let id = site.draft(weekly, "BÍ MẬT").await;
        let at = (site.app.clock().now() + Duration::from_hours(1)).to_rfc3339();
        let answer = site.command(id, "schedule", json!({ "at": at })).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let uri = "/api/v1/kernel/settings/engage.newsletter_sender_phone";
        let removed = site.app.delete(uri).token("boss").send().await.unwrap();
        assert!(removed.status_code().is_success(), "{}", removed.text());
        site.app.clock().advance(Duration::from_hours(2));
        settle(&site.app).await;
        assert_eq!(site.campaign(id).await["status"], "failed");
        site.app.clock().advance(Duration::from_mins(15));
        settle(&site.app).await;
        assert_eq!(
            told(&notifier),
            expected("engage.campaigns_stopped", "engage.newsletter.send", &[root(&site.app)])
        );
        assert!(!format!("{:?}", notifier.sent()).contains("MẬT"));
    })
    .await
    .unwrap();
}

/// Giờ của bài lấy trước lúc ghi event: bài ghi sát ranh giới, event rơi sang khung sau, thì lượt báo của khung sau vẫn phải thấy nó.
#[tokio::test]
async fn viec_sat_ranh_gioi_khung_khong_bi_sot() {
    TestDatabase::run(async |test| {
        let (app, _) = forms::app(test).await;
        let hour = Timestamp::parse_rfc3339("2026-12-22T04:00:00Z").unwrap();
        app.clock().set(hour - Duration::from_secs(1));
        forms::make(&app, forms::contact("f")).await;
        forms::send(&app, "f", forms::filled("Ada", ADA)).await;
        let units = crate::notice::waiting(&app.default_tenant(), Queue::Submissions, hour).await;
        assert_eq!(units.unwrap().into_iter().collect::<Vec<_>>(), [root(&app)]);
    })
    .await
    .unwrap();
}

/// Máy chủ không có module `notifications`: mọi thứ chạy như thường, không xếp việc thừa nào.
#[tokio::test]
async fn khong_co_module_thong_bao_van_chay() {
    TestDatabase::run(async |test| {
        let (app, _) = forms::app(test).await;
        let form = forms::make(&app, forms::contact("f")).await;
        forms::send(&app, "f", forms::filled("Ada", ADA)).await;
        deliver(&app).await;
        let read = autoxide_testkit::all_tenants(app.database()).read();
        // raw-sql: hàng đợi của kernel không có record.
        let jobs: Vec<(String,)> = read.sql("SELECT kind FROM engage_jobs").all().await.unwrap();
        assert!(!jobs.iter().any(|(kind,)| kind == crate::notice::KIND), "{jobs:?}");
        assert_eq!(forms::inbox(&app, &forms::id(&form), "").await.len(), 1);
    })
    .await
    .unwrap();
}

/// Gói của khách chỉ đọc: hạn xử lý báo cáo không dừng theo gói, nên vẫn báo. Khách khác không có việc thì không ai ở đó được báo.
#[tokio::test]
async fn khach_chi_doc_van_duoc_bao() {
    TestDatabase::run(async |test| {
        let (notifier, plan) = (Arc::new(FakeNotifier::new()), Arc::new(Plan::default()));
        let app = builder(test)
            .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
            .setting("AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT", "1")
            .provide::<dyn Entitlements>(plan.clone())
            .provide::<dyn Notifier>(notifier.clone())
            .tenant("a")
            .tenant("b")
            .user_in("a", "boss", 1, &comments::ALL)
            .user_in("a", "lan", comments::LAN, &[])
            .build()
            .await
            .unwrap();
        comments::turn_on(&app, "boss").await;
        let a = app.tenant("a").await.unwrap();
        let entry = comments::published(&app, "boss", "bai", None).await;
        comments::ready(&app, &a, "lan", comments::LAN, "Lan").await;
        comments::write(&app, "lan", &entry, "Chờ duyệt").await;
        plan.lock();
        settle(&app).await;
        app.clock().advance(Duration::from_hours(2));
        settle(&app).await;
        let unit = root_of(a.id()).as_uuid();
        assert_eq!(
            told(&notifier),
            expected("engage.comments_waiting", "engage.comments.moderate", &[unit])
        );
    })
    .await
    .unwrap();
}
