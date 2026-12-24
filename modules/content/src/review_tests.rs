//! Gửi / từ chối duyệt khi khách đòi xác nhận lại (`review.rs`), và nhãn AI khi dịch cùng lúc với khôi phục
//! (`translations.rs`). Phần còn lại của nhãn AI và duyệt ở `ai_label_tests.rs`. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::ai_label_tests::{PUBLISHER, label, send};

/// Khách đòi xác nhận lại trước khi dùng `content.publish`: người duyệt có phiên cũ từ chối bài thì được mời xác nhận lại
/// (`step_up_required`), không phải "thiếu `content.write`" — lỗi mà họ không làm gì được. Yêu cầu duyệt còn nguyên.
#[tokio::test]
async fn tu_choi_duyet_voi_phien_cu_thi_moi_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let reviewer = |user: u128| {
            let names = ["content.read", "content.publish"].map(str::to_owned);
            Principal::new(Uuid::from_u128(user), names)
        };
        let app = TestApp::builder(test)
            .user("ada", 1, &PUBLISHER)
            .principal("old", crate::support_tests::stale(reviewer(2), "content.publish"))
            .principal("fresh", reviewer(3))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let new = json!({"kind": "post", "locale": "vi", "title": "Chờ duyệt"});
        let (_, made) = send(&app, "POST", "ada", "/entries", Some(new)).await;
        let uri = format!("/entries/{}/request-review", made["data"]["id"].as_str().unwrap());
        assert_eq!(send(&app, "POST", "ada", &uri, None).await.0, StatusCode::OK);
        let (status, problem) = send(&app, "DELETE", "old", &uri, None).await;
        assert_eq!(
            (status, &problem["code"]),
            (StatusCode::UNAUTHORIZED, &json!("step_up_required"))
        );
        let (status, state) = send(&app, "DELETE", "fresh", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{state}");
    })
    .await
    .unwrap();
}

/// Dịch đúng lúc mục gốc được khôi phục về bản của người viết: chữ chép đi và nhãn chép theo luôn cùng một trạng thái —
/// không bao giờ có chữ của máy mang nhãn `none`.
#[tokio::test]
async fn dich_dung_luc_khoi_phuc_khong_mat_nhan() {
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(2), PUBLISHER.map(str::to_owned))
            .via_api_key(Uuid::from_u128(20))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("ada", 1, &PUBLISHER)
            .principal("bot", agent)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for round in 0..6 {
            let new = json!({"kind": "post", "locale": "vi", "title": format!("Người {round}")});
            let (_, made) = send(&app, "POST", "ada", "/entries", Some(new)).await;
            let id = made["data"]["id"].as_str().unwrap();
            let uri = format!("/entries/{id}");
            let (_, saved) = send(&app, "GET", "ada", &format!("{uri}/revisions"), None).await;
            let first = saved["data"][0]["id"].as_str().unwrap();
            let by_bot = json!({"title": format!("Máy {round}")});
            assert_eq!(send(&app, "PATCH", "bot", &uri, Some(by_bot)).await.0, StatusCode::OK);
            let restore = format!("{uri}/revisions/{first}/restore");
            let translations = format!("{uri}/translations");
            let english = json!({"locale": "en"});
            let ((restored, _), (status, copy)) = tokio::join!(
                send(&app, "POST", "ada", &restore, None),
                send(&app, "POST", "ada", &translations, Some(english)),
            );
            assert_eq!((restored, status), (StatusCode::OK, StatusCode::CREATED), "{copy}");
            let by_machine = copy["data"]["title"].as_str().unwrap().starts_with("Máy");
            let state = label(&app, copy["data"]["id"].as_str().unwrap()).await;
            assert_eq!(state["label"] == "ai_generated", by_machine, "{state} {copy}");
        }
    })
    .await
    .unwrap();
}
