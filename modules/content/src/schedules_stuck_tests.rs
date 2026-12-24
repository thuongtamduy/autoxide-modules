//! Lịch không bị kẹt `pending` (`schedules_run.rs`): job đầu chết mà `gave_up` không chạy thì job dự phòng làm nốt; lịch
//! đăng trễ quá một ngày thì không đăng nữa. Chạy trên cả SQLite và PostgreSQL.

use autoxide_kernel::access::Principal;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::publish::Action;
use crate::publish_tests::payloads;
use crate::schedules_tests::{
    ADA, ada, app, entry, later, new_post, publications, schedule_ok, service, stored, uuid,
};
use crate::support_tests::SqlQueries as _;

/// Job đầu của lịch vào dead-letter mà `gave_up` không chạy: đúng trạng thái còn lại trong database khi tiến trình chết
/// giữa hai bước đó.
async fn die_before_gave_up(app: &TestApp, schedule: &str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let dead = write
        .sql(
            "UPDATE content_jobs SET failed_at = created_at, attempts = max_attempts, \
             last_error = 'stopped' WHERE unique_key = :key",
        )
        .bind("key", format!("schedule:{schedule}"))
        .execute()
        .await
        .unwrap();
    assert_eq!(dead, 1);
    write.commit().await.unwrap();
}

/// Tiến trình chết đúng lúc job hết lượt: lịch chưa ai đánh hỏng, một giờ sau job dự phòng đăng bài. Chạy thêm nữa không
/// đăng lần hai.
#[tokio::test]
async fn job_dau_chet_thi_job_du_phong_lam_not() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Bị kẹt").await;
        let publish = schedule_ok(&app, &id, &etag, "publish", 30).await;
        die_before_gave_up(&app, &publish).await;
        later(&app, 31).await;
        assert_eq!(stored(&tenant, &publish).await.status, "pending", "job đầu đã chết");
        assert_eq!(later(&app, 60).await, 1);
        assert_eq!(stored(&tenant, &publish).await.status, "done");
        assert_eq!(entry(&tenant, &id).await.status, "published");
        service(&app).run_schedule(&tenant, uuid(&publish)).await.unwrap();
        assert_eq!(publications(&tenant, &id).await, 1, "đăng đúng một lần");
    })
    .await
    .unwrap();
}

/// Job dự phòng của lịch bị kẹt cũng kiểm như job đầu: người hẹn mất quyền thì lịch hỏng có mã, có event, không đăng.
#[tokio::test]
async fn job_du_phong_van_kiem_quyen() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Mất quyền").await;
        let publish = schedule_ok(&app, &id, &etag, "publish", 30).await;
        die_before_gave_up(&app, &publish).await;
        let reader = Principal::new(Uuid::from_u128(ADA), ["content.read".to_owned()]);
        app.users().set("ada", reader);
        later(&app, 91).await;
        let failed = stored(&tenant, &publish).await;
        assert_eq!(failed.error_code.as_deref(), Some("permission_revoked"));
        assert_eq!(entry(&tenant, &id).await.status, "draft");
        assert_eq!(payloads(&app, "content.schedule_failed").await.len(), 1);
    })
    .await
    .unwrap();
}

/// Lịch thường: job dự phòng thấy lịch đã xong / đã huỷ thì không làm gì.
#[tokio::test]
async fn lich_da_xong_thi_job_du_phong_khong_lam_gi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Bình thường").await;
        let publish = schedule_ok(&app, &id, &etag, "publish", 30).await;
        assert_eq!(later(&app, 31).await, 1);
        let done = stored(&tenant, &publish).await;
        // Gỡ tay sau khi lịch đã đăng: job dự phòng không đưa bài lên lại.
        service(&app)
            .change_status(&tenant, &ada(), uuid(&id), Action::Unpublish, None)
            .await
            .unwrap();
        assert_eq!(later(&app, 60).await, 1);
        assert_eq!(stored(&tenant, &publish).await, done);
        assert_eq!(entry(&tenant, &id).await.status, "draft");
        assert_eq!(publications(&tenant, &id).await, 1);
    })
    .await
    .unwrap();
}

/// Máy chủ dừng lâu: lịch đăng trễ chưa tới một ngày thì vẫn đăng, trễ hơn thì `failed` với `content.schedule_missed`, một
/// event dù hai job cùng tới. Lịch gỡ thì trễ mấy cũng gỡ.
#[tokio::test]
async fn tre_qua_mot_ngay_thi_khong_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (soon, etag) = new_post(&app, "ada", "Trễ vừa").await;
        let in_time = schedule_ok(&app, &soon, &etag, "publish", 120).await;
        let (old, etag) = new_post(&app, "ada", "Trễ lâu").await;
        let missed = schedule_ok(&app, &old, &etag, "publish", 30).await;
        let (live, _) = new_post(&app, "ada", "Phải gỡ").await;
        service(&app)
            .change_status(&tenant, &ada(), uuid(&live), Action::Publish, None)
            .await
            .unwrap();
        let down = schedule_ok(&app, &live, "*", "unpublish", 30).await;

        // Hẹn lúc +30 phút, máy chủ chạy lại lúc +25 giờ: trễ 24 giờ rưỡi; lịch +120 phút thì trễ 23 giờ.
        later(&app, 25 * 60).await;
        assert_eq!(stored(&tenant, &in_time).await.status, "done");
        assert_eq!(entry(&tenant, &soon).await.status, "published");
        let row = stored(&tenant, &missed).await;
        assert_eq!(
            (row.status.as_str(), row.error_code.as_deref()),
            ("failed", Some("content.schedule_missed"))
        );
        assert_eq!(row.requested_by, None, "bỏ ảnh chụp quyền");
        assert_eq!(entry(&tenant, &old).await.status, "draft");
        assert_eq!(stored(&tenant, &down).await.status, "done");
        assert_eq!(entry(&tenant, &live).await.status, "draft");
        let events = payloads(&app, "content.schedule_failed").await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["after"]["error_code"], json!("content.schedule_missed"));

        // Hẹn lại được ngay.
        schedule_ok(&app, &old, "*", "publish", 30).await;
        later(&app, 31).await;
        assert_eq!(entry(&tenant, &old).await.status, "published");
    })
    .await
    .unwrap();
}

/// Hẹn "gỡ rồi đăng lại" mà cả hai cùng trễ quá một ngày: bài vẫn còn trên website như người hẹn muốn. Vế gỡ chạy đúng giờ mà
/// vế đăng trễ thì theo luật chung: không đăng.
#[tokio::test]
async fn cap_go_roi_dang_lai_cung_tre_thi_bai_van_con() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let pair = async |title: &str| {
            let (id, _) = new_post(&app, "ada", title).await;
            let publish = Action::Publish;
            let done = service(&app).change_status(&tenant, &ada(), uuid(&id), publish, None).await;
            done.unwrap();
            let down = schedule_ok(&app, &id, "*", "unpublish", 30).await;
            let up = schedule_ok(&app, &id, "*", "publish", 60).await;
            (id, down, up)
        };
        let (both, down, up) = pair("Cùng trễ").await;
        later(&app, 26 * 60).await;
        assert_eq!(stored(&tenant, &down).await.status, "done");
        assert_eq!(stored(&tenant, &up).await.status, "done");
        assert_eq!(entry(&tenant, &both).await.status, "published");

        let (one, _, up) = pair("Chỉ đăng trễ").await;
        later(&app, 31).await;
        assert_eq!(entry(&tenant, &one).await.status, "draft");
        later(&app, 26 * 60).await;
        let late = stored(&tenant, &up).await;
        assert_eq!(late.error_code.as_deref(), Some("content.schedule_missed"));
        assert_eq!(entry(&tenant, &one).await.status, "draft");
    })
    .await
    .unwrap();
}
