//! Event của lệnh ẩn nằm ở chủ đề nào: trang hoạt động của bài (core đọc nhật ký theo chủ đề) mở cho ai xem được bài, nên ở đó không được có người ra
//! lệnh, người gỡ, ID lệnh hay lý do. App của test không có module `audit`, nên kiểm ngay ở bảng event mà nhật ký chép từ đó. Chạy trên SQLite
//! và PostgreSQL.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::root_of;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{call, entry, id, made, publish};
use crate::restrictions_public_tests::{lift, restrict};
use crate::schedules_tests::at;

const EDITOR: u128 = 0xed;
const LEGAL: u128 = 0x1e;
const LIFTER: u128 = 0x11f;
const CHIEF: u128 = 0xc1;

/// Bảng event của core, phần test cần đọc.
#[derive(autoxide_kernel::db::Record, Clone, Debug)]
#[record(table = "content_events", scope = tenant)]
struct Told {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: autoxide_kernel::db::TenantKey,
    name: String,
    subject: Option<String>,
    actor_user_id: Option<Uuid>,
    actor_kind: Option<String>,
    payload: String,
}

/// Mọi event có chủ đề `subject`, cũ trước.
async fn about(app: &TestApp, subject: &str) -> Vec<Told> {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let find = read.find::<Told>().filter(Told::SUBJECT.eq(Some(subject.to_owned())));
    find.order_asc(Told::ID).all().await.unwrap()
}

/// (tên event, người làm; `None`: hệ thống).
fn steps(rows: &[Told]) -> Vec<(&str, Option<u128>)> {
    let step = |row: &'_ Told| row.actor_user_id.map(|user| user.as_u128());
    rows.iter().map(|row| (row.name.as_str(), step(row))).collect()
}

/// Biên tập viên, người ra lệnh ẩn, người gỡ ẩn, người gỡ ẩn kèm đăng là bốn tài khoản khác nhau.
async fn app(test: &TestDatabase) -> TestApp {
    let editor = ["content.read", "content.write", "content.delete", "content.publish"];
    TestApp::builder(test)
        .user("editor", EDITOR, &editor)
        .user("legal", LEGAL, &["content.read", "content.restrictions.manage"])
        .user("lifter", LIFTER, &["content.read", "content.restrictions.lift"])
        .user("chief", CHIEF, &["content.read", "content.restrictions.lift", "content.publish"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn trang_hoat_dong_khong_ke_ai_ra_lenh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = id(&entry(&app, "editor", None, "post", "Bài", "bai").await);
        publish(&app, "editor", &post).await;
        let later = json!({"action": "publish", "run_at": at(60)});
        made(&app, &format!("/entries/{post}/schedules"), "editor", later).await;

        // Hai lệnh chồng nhau, gỡ một, sửa bài rồi gỡ nốt kèm đăng; một lệnh nữa, gỡ thường.
        let first = restrict(&app, "legal", &post).await;
        let second = restrict(&app, "legal", &post).await;
        lift(&app, "lifter", &first).await;
        let change = Some(json!({"title": "Đã sửa"}));
        let uri = format!("/entries/{post}");
        assert_eq!(call(&app, "PATCH", &uri, "editor", change).await.0, StatusCode::OK);
        let why = json!({"lift_reason": "Đã bỏ đoạn sai"});
        made(&app, &format!("/restrictions/{second}/lift-and-publish"), "chief", why).await;
        let third = restrict(&app, "legal", &post).await;
        lift(&app, "lifter", &third).await;
        // Xoá bản gốc khi bài còn, và khi bài đã xoá: cả hai đều không kể ở chủ đề của bài.
        let erase = async |order: &str| {
            let why = Some(json!({"erase_reason": "Chủ dữ liệu đòi xoá"}));
            let uri = format!("/restrictions/{order}/erase-content");
            let (status, answer) = call(&app, "POST", &uri, "lifter", why).await;
            assert!(status.is_success(), "{answer}");
        };
        erase(&first).await;
        assert!(call(&app, "DELETE", &uri, "editor", None).await.0.is_success());
        erase(&second).await;

        let rows = about(&app, &format!("content.entry:{post}")).await;
        let moved = ("content.entry_visibility_changed", None);
        let editor = Some(EDITOR);
        assert_eq!(
            steps(&rows),
            [
                ("content.entry_created", editor),
                ("content.entry_published", editor),
                ("content.schedule_created", editor),
                // Lệnh đầu huỷ luôn lịch đăng: dòng đó cũng không nêu ai.
                ("content.schedule_canceled", None),
                moved,
                moved,
                moved,
                ("content.entry_updated", editor),
                moved,
                // Đăng là việc biên tập, nên có tên người đăng như mọi lần đăng.
                ("content.entry_published", Some(CHIEF)),
                moved,
                moved,
                ("content.entry_unpublished", editor),
                ("content.entry_deleted", editor),
            ],
            "{rows:#?}"
        );
        let bare =
            json!({"org_id": root_of(app.default_tenant().id()).as_uuid(), "entry_id": post});
        let people = [LEGAL, LIFTER].map(|user| Uuid::from_u128(user).to_string());
        for row in &rows {
            if row.actor_user_id.is_none() {
                assert_eq!(row.actor_kind.as_deref(), Some("system"), "{row:?}");
            }
            if row.name == moved.0 {
                assert_eq!(serde_json::from_str::<Value>(&row.payload).unwrap(), bare);
            }
            assert!(!row.name.contains("restrict"), "{row:?}");
            for secret in people.iter().chain([&first, &second, &third]) {
                assert!(!row.payload.contains(secret), "{row:?}");
            }
            assert!(!row.payload.contains("defamation"), "{row:?}");
        }

        // Chủ đề của lệnh: đủ từng bước, đúng người làm, và vẫn nêu bài nào cho nơi nhận.
        let hid = ("content.entry_restricted", Some(LEGAL));
        let lifted = |by| ("content.entry_restriction_lifted", Some(by));
        let erased = ("content.restriction_content_erased", Some(LIFTER));
        for (order, expected) in [
            (&first, vec![hid, lifted(LIFTER), erased]),
            (&second, vec![hid, lifted(CHIEF), erased]),
            (&third, vec![hid, lifted(LIFTER)]),
        ] {
            let rows = about(&app, &format!("content.restriction:{order}")).await;
            assert_eq!(steps(&rows), expected);
            for row in &rows {
                let payload: Value = serde_json::from_str(&row.payload).unwrap();
                assert_eq!(
                    (&payload["entry_id"], &payload["restriction_id"]),
                    (&json!(post), &json!(order))
                );
            }
        }
        // Loại của lệnh không khai với core: không ai mở được trang hoạt động của nó.
        let known = app.modules().resources().types();
        assert!(known.contains(&"content.entry") && known.contains(&"content.term"), "{known:?}");
        assert!(!known.contains(&"content.restriction"), "{known:?}");
    })
    .await
    .unwrap();
}
