//! Thứ không đọc được: loại có chủ hay có dữ liệu cá nhân (không bao giờ quét), và module đang tắt trên máy chủ.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::content::Contents;

use super::ai_kit::{Robot, settings};
use super::*;
use crate::service::ModerationService;

#[tokio::test]
async fn loai_co_chu_hay_co_du_lieu_ca_nhan_khong_bao_gio_quet() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let contents: Contents = app.modules().contents();
        for key in ["shop.item", "shop.wish", "shop.buyer"] {
            assert!(contents.kind(key).is_some(), "{key}: module `shop` có khai");
        }
        let service = app.api::<ModerationService>().unwrap();
        let of_shop = |key: &&str| key.starts_with("shop.");
        let kinds: Vec<&str> =
            service.registry.kinds().map(|known| known.kind.key()).filter(of_shop).collect();
        assert_eq!(kinds, ["shop.item"]);
        for key in ["shop.wish", "shop.buyer"] {
            assert!(service.registry.kind(key).is_none(), "{key}");
        }
    })
    .await
    .unwrap();
}

/// Máy chủ tắt module `shop` rồi bật lại: trong lúc đó không gì hỏng, không mục nào hiện, không mục nào mất, không gửi gì cho AI; bật lại thì lượt
/// mỗi ngày tìm ra cả thứ đã lưu mà chưa kịp quét.
#[tokio::test]
async fn module_nguon_dang_tat_thi_giu_nguyen_muc() {
    TestDatabase::run(async |test| {
        let (shelf, robot) = (Arc::new(Shelf::default()), Arc::new(Robot::default()));
        let with = |shop_is_on: bool| {
            let app = TestApp::builder(test).module(crate::module_with(robot.clone()));
            let app = app.user("ada", 0xada, if shop_is_on { &ALL[..] } else { &ALL[..4] });
            let shop = Shop(shelf.clone());
            if shop_is_on { app.module(shop) } else { app.module_turned_off(shop) }
        };
        let app = with(true).build().await.unwrap();
        app.clock().set(Timestamp::now());
        ok(&app, "ada", "PUT", "/ai", Some(settings(json!({})))).await;
        let pod = shelf.put(&app.default_tenant(), root(&app), "Pod");
        saved(&app.default_tenant(), pod).await;
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Pod"]);
        let bad = shelf.put(&app.default_tenant(), root(&app), "Món XẤU");
        drop(app);

        // "Pod" còn chờ AI.
        let app = with(false).build().await.unwrap();
        app.clock().set(Timestamp::now());
        ok(&app, "ada", "POST", "/rescans", None).await;
        settle(&app).await;
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, Vec::<String>::new());
        assert_eq!(open_items(&app, "ada", None).await, Some(0));
        assert!(robot.take().is_empty(), "không gửi gì của module đang tắt");
        let runs = ok(&app, "ada", "GET", "/rescans", None).await;
        assert_eq!(runs["data"][0]["status"], "done", "{runs}");
        assert_eq!(super::flow::rows(&app).await, 1, "mục không bị đóng");
        drop(app);

        let app = with(true).build().await.unwrap();
        app.clock().set(Timestamp::now());
        assert_eq!(titles(&app, "ada", "").await, ["Pod"]);
        assert_eq!(daily(&app).await, "daily");
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;
        let mut now = titles(&app, "ada", "").await;
        now.sort();
        assert_eq!(now, ["Món XẤU", "Pod"]);
        let tenant = app.default_tenant();
        let read = tenant.db().read_latest();
        let checks = read.find::<crate::entity::AiCheck>().all().await.unwrap();
        assert!(checks.iter().any(|row| row.record_id == bad));
    })
    .await
    .unwrap();
}

/// Chạy lượt mỗi ngày như lịch của core; trả lý do của lượt vừa lập.
async fn daily(app: &TestApp) -> String {
    let (service, tenant) = (app.api::<ModerationService>().unwrap(), app.default_tenant());
    let transaction = tenant.db().begin_write().await.unwrap();
    let run = crate::rescan::start(&service, &transaction, &tenant, crate::rescan::Reason::Daily);
    let run = run.await.unwrap();
    transaction.commit().await.unwrap();
    settle(app).await;
    run.reason
}
