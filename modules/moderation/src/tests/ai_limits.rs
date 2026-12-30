//! Trần mỗi ngày, và mọi kiểu AI hỏng: khoá sai, hết tiền, bận, chậm, trả lời bậy. Việc lưu và từ khoá không bị ảnh hưởng ở trường hợp nào.

use autoxide_kernel::time::Duration;
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_notifications::api::{Notifier, Recipient};

use super::ai_kit::{KEY, Robot, Stage, settings, stage};
use super::*;
use crate::ai::provider::{Failure, Halt};

async fn shelve(stage: &Stage, names: impl IntoIterator<Item = String>) {
    for name in names {
        let id = stage.shelf.put(&stage.tenant, root(&stage.app), &name);
        saved(&stage.tenant, id).await;
    }
}

#[tokio::test]
async fn het_luot_thi_chay_tiep_hom_sau() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        for n in 0..5 {
            stage.shelf.put(&stage.tenant, root(&stage.app), &format!("Món cũ {n}"));
        }
        stage.turn_on(json!({"daily_limit": 3})).await;
        stage.wait(Duration::from_secs(31)).await;
        assert_eq!(stage.robot.take().len(), 3);
        let status = stage.status().await;
        assert_eq!((&status["used_today"], &status["waiting"]), (&json!(3), &json!(2)));
        // Hết lượt thì thử khoá cũng không gọi; từ khoá vẫn quét.
        let (code, problem) = send(&stage.app, "ada", "POST", "/ai/test", "", None).await;
        assert_eq!(
            (code, text(&problem, "code")),
            (StatusCode::CONFLICT, "moderation.ai_limit_reached")
        );
        stage.save(Uuid::now_v7(), "Vape").await;
        assert_eq!(titles(&stage.app, "ada", "").await, ["Vape"]);
        assert!(stage.robot.take().is_empty());

        // Hôm sau tự chạy tiếp, việc mới trước việc cũ, vẫn trong trần.
        stage.wait(Duration::from_hours(24)).await;
        let calls = stage.robot.take();
        assert_eq!(calls.len(), 3);
        assert!(calls[0].data.contains("Vape"), "{}", calls[0].data);
        assert_eq!(stage.status().await["waiting"], json!(0));

        // Nâng trần thì chạy ngay, không đợi hôm sau.
        shelve(&stage, ["Món mới".to_owned()]).await;
        stage.wait(Duration::from_secs(31)).await;
        assert!(stage.robot.take().is_empty());
        let raise = settings(json!({"daily_limit": 10, "api_key": null, "accept_notice": null}));
        ok(&stage.app, "ada", "PUT", "/ai", Some(raise)).await;
        settle(&stage.app).await;
        assert_eq!(stage.robot.take().len(), 1);
    })
    .await
    .unwrap();
}

/// Nhiều bên cùng lấy lượt: không vượt trần, kể cả lúc sang ngày mới.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_luc_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        stage.turn_on(json!({"daily_limit": 5})).await;
        let service = stage.app.api::<crate::service::ModerationService>().unwrap();
        for _ in 0..2 {
            let settings = Arc::new(stage.row().await);
            let runs = (0..12).map(|_| {
                let (service, tenant) = (service.clone(), stage.tenant.clone());
                let (settings, clock) = (settings.clone(), stage.app.clock().clone());
                let ask = async move {
                    let question = crate::ai::settings::sample(false);
                    let wait = std::time::Duration::from_secs(1);
                    service.ask(&tenant, &settings, &question, wait).await.unwrap();
                };
                tokio::spawn(async move { clock.run(ask).await })
            });
            for run in runs.collect::<Vec<_>>() {
                run.await.unwrap();
            }
            assert_eq!(stage.robot.take().len(), 5);
            stage.app.clock().advance(Duration::from_hours(24));
        }
        // Máy chủ khác có đồng hồ chậm, còn ở ngày hôm qua: không mở lại được ngày cũ để đếm từ đầu.
        let before = stage.row().await;
        stage.app.clock().advance(Duration::from_hours(-48));
        let (question, wait) =
            (crate::ai::settings::sample(false), std::time::Duration::from_secs(1));
        service.ask(&stage.tenant, &before, &question, wait).await.unwrap();
        assert!(stage.robot.take().is_empty());
        let after = stage.row().await;
        assert_eq!((after.used, after.used_on), (before.used, before.used_on));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_sai_het_tien_thi_ngung_va_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let (shelf, robot) = (Arc::new(Shelf::default()), Arc::new(Robot::default()));
        let notifier = Arc::new(FakeNotifier::new());
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .provide::<dyn Notifier>(notifier.clone())
            .module(Shop(shelf.clone()))
            .module(crate::module_with(robot.clone()))
            .build()
            .await
            .unwrap();
        app.clock().set(autoxide_kernel::time::Timestamp::now());
        let tenant = app.default_tenant();
        let stage = Stage { app, shelf, robot, drawer: Arc::default(), tenant };
        stage.turn_on(json!({})).await;
        for (halt, reason) in [(Halt::Key, "key"), (Halt::Money, "money"), (Halt::Model, "model")] {
            stage.robot.say(Err(Failure::Halt(halt)));
            shelve(&stage, (0..3).map(|n| format!("{reason} {n}"))).await;
            stage.wait(Duration::from_secs(31)).await;
            assert_eq!(stage.robot.take().len(), 1, "ngừng ngay từ lượt đầu");
            let status = stage.status().await;
            assert_eq!(
                (text(&status, "state"), text(&status, "stopped_reason")),
                ("stopped", reason)
            );
            assert_eq!(status["waiting"], json!(3), "không mất việc nào");
            // Lưu thêm, để qua mấy ngày: không thử lại, không báo lại. Từ khoá vẫn quét.
            stage.save(Uuid::now_v7(), &format!("Vape {reason}")).await;
            stage.wait(Duration::from_hours(50)).await;
            assert!(stage.robot.take().is_empty());
            assert!(!titles(&stage.app, "ada", "").await.is_empty());
            let told = notifier.sent();
            let stops = told.iter().filter(|one| one.kind == "moderation.ai_stopped");
            let stops: Vec<_> = stops.collect();
            assert_eq!(stops.len(), 1, "{reason}");
            let Recipient::Holders(group) = &stops[0].recipient else { panic!("{:?}", stops[0]) };
            assert_eq!(
                (group.permission.as_str(), group.unit),
                ("moderation.ai", root(&stage.app))
            );
            assert!(!format!("{told:?}").contains("SECRET"));
            notifier.clear();
            // Thử lại mà vẫn hỏng: vẫn ngừng. Thử được thì chạy tiếp phần đang chờ.
            stage.robot.say(Err(Failure::Halt(halt)));
            let answer = ok(&stage.app, "ada", "POST", "/ai/test", None).await;
            assert_eq!(answer["data"], json!({"works": false, "problem": reason}));
            assert_eq!(text(&stage.status().await, "state"), "stopped");
            let answer = ok(&stage.app, "ada", "POST", "/ai/test", None).await;
            assert_eq!(answer["data"], json!({"works": true, "problem": null}));
            stage.robot.take();
            settle(&stage.app).await;
            assert_eq!(stage.robot.take().len(), 4);
            assert_eq!(text(&stage.status().await, "state"), "on");
        }
        // Lưu khoá khác cũng gỡ lệnh ngừng.
        stage.robot.say(Err(Failure::Halt(Halt::Key)));
        stage.save(Uuid::now_v7(), "Món nữa").await;
        assert_eq!(text(&stage.status().await, "state"), "stopped");
        let key =
            settings(json!({"api_key": KEY.replace("000000", "111111"), "accept_notice": null}));
        ok(&stage.app, "ada", "PUT", "/ai", Some(key)).await;
        stage.robot.take();
        settle(&stage.app).await;
        let calls = stage.robot.take();
        assert!(calls.len() == 1 && calls[0].key.contains("111111"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ban_hay_cham_thi_gian_cach() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        stage.turn_on(json!({})).await;
        shelve(&stage, (0..3).map(|n| format!("Món {n}"))).await;
        stage.robot.say(Err(Failure::Busy(None)));
        stage.robot.say(Err(Failure::Busy(Some(600))));
        stage.wait(Duration::from_secs(31)).await;
        assert_eq!(stage.robot.take().len(), 1, "một lượt bận là cả khách nghỉ");
        assert!(stage.status().await["paused_until"].is_string());
        // Lưu thêm trong lúc nghỉ không làm gọi sớm hơn.
        shelve(&stage, ["Món thêm".to_owned()]).await;
        stage.wait(Duration::from_secs(20)).await;
        assert!(stage.robot.take().is_empty());
        stage.wait(Duration::from_secs(61)).await;
        assert_eq!(stage.robot.take().len(), 1);
        // Nhà cung cấp bảo chờ 10 phút thì chờ đủ.
        stage.wait(Duration::from_mins(5)).await;
        assert!(stage.robot.take().is_empty());
        stage.wait(Duration::from_mins(6)).await;
        assert_eq!(stage.robot.take().len(), 4);
        let row = stage.row().await;
        assert_eq!((row.busy_count, row.paused_until, row.stopped), (0, None, None));

        // Một món làm lần nào cũng quá hạn: ba lần thì thôi, món khác vẫn được xem.
        for _ in 0..3 {
            stage.robot.say(Err(Failure::Slow));
        }
        let long = Uuid::now_v7();
        stage.save(long, "Món quá dài").await;
        for _ in 0..4 {
            // Event lặp lại mà chữ không đổi: không làm quên số lần đã hỏng.
            saved(&stage.tenant, long).await;
            stage.wait(Duration::from_hours(3)).await;
        }
        assert_eq!(stage.robot.take().len(), 3);
        let status = stage.status().await;
        assert_eq!((&status["failed"], &status["waiting"]), (&json!(1), &json!(0)));
        stage.save(Uuid::now_v7(), "Món khác").await;
        assert_eq!(stage.robot.take().len(), 1);
        // Đổi model: bản ghi đã thôi thử được thử lại.
        let other = settings(json!({"model": "other", "api_key": null, "accept_notice": null}));
        ok(&stage.app, "ada", "PUT", "/ai", Some(other)).await;
        settle(&stage.app).await;
        let calls = stage.robot.take();
        assert!(calls.len() == 1 && calls[0].data.contains("quá dài"));
        assert_eq!(stage.status().await["failed"], json!(0));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tra_loi_hong_thi_thu_it_lan_roi_thoi() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        stage.turn_on(json!({})).await;
        let id = Uuid::now_v7();
        for answer in ["Xin lỗi, tôi không thể", "{\"findings\": \"không\"}", "[]"] {
            stage.robot.say(Ok(answer));
        }
        stage.save(id, "Vape XẤU").await;
        // Từ khoá không chờ AI.
        assert_eq!(titles(&stage.app, "ada", "").await, ["Vape XẤU"]);
        for _ in 0..4 {
            stage.wait(Duration::from_hours(3)).await;
        }
        assert_eq!(stage.robot.take().len(), 3);
        assert_eq!(stage.status().await["failed"], json!(1));
        // Chữ đổi thì được xem lại.
        stage.save(id, "Món XẤU").await;
        assert_eq!(stage.robot.take().len(), 1);
        assert_eq!(only(&stage.app).await["ai_matches"].as_array().unwrap().len(), 1);
        assert_eq!(stage.status().await["failed"], json!(0));

        // Món nào cũng hỏng thì là tại model: ngừng, đừng đốt hết lượt của ngày.
        for _ in 0..20 {
            stage.robot.say(Ok("?"));
        }
        shelve(&stage, (0..15).map(|n| format!("Hỏng {n}"))).await;
        stage.wait(Duration::from_secs(31)).await;
        assert_eq!(stage.robot.take().len(), 10);
        assert_eq!(text(&stage.status().await, "stopped_reason"), "refused");
    })
    .await
    .unwrap();
}

/// Tắt AI khi còn việc chờ: việc đó không được kể là đang chờ, vì không ai sẽ làm. Bật lại thì nó được làm.
#[tokio::test]
async fn tat_khi_con_viec_cho_thi_khong_ke_ma_bat_lai_van_lam() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        stage.turn_on(json!({"daily_limit": 1})).await;
        shelve(&stage, ["Một XẤU".to_owned(), "Hai XẤU".to_owned()]).await;
        stage.wait(Duration::from_secs(31)).await;
        assert_eq!(stage.robot.take().len(), 1);
        assert_eq!(stage.status().await["waiting"], json!(1));
        ok(&stage.app, "ada", "POST", "/ai/turn-off", None).await;
        stage.wait(Duration::from_mins(5)).await;
        assert_eq!(stage.status().await["waiting"], json!(0));
        assert_eq!(stage.checks().await.iter().filter(|row| row.due_at.is_some()).count(), 1);
        assert!(stage.robot.take().is_empty());
        stage.turn_on(json!({"daily_limit": 5})).await;
        stage.wait(Duration::from_secs(31)).await;
        assert_eq!(stage.robot.take().len(), 1);
        assert_eq!(titles(&stage.app, "ada", "").await.len(), 2);
    })
    .await
    .unwrap();
}
