//! Việc của AI chạy cùng lúc với người sửa hàng, đổi cài đặt, và với chính nó.

use autoxide_kernel::time::Duration;

use super::ai_kit::*;
use super::*;

/// Hàng đổi đúng lúc AI đang đọc chữ cũ: câu trả lời đó bị bỏ, chữ mới được xem.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doi_trong_luc_ai_dang_xem() {
    TestDatabase::run(async |test| {
        let stage = Arc::new(stage(test).await);
        stage.turn_on(json!({})).await;
        let id = Uuid::now_v7();
        let (inside, handle) = (stage.clone(), tokio::runtime::Handle::current());
        *stage.robot.during.lock().unwrap() = Some(Box::new(move || {
            let edit = async {
                inside.shelf.set(&inside.tenant, id, root(&inside.app), "Chữ mới XẤU", "");
                saved(&inside.tenant, id).await;
                deliver(&inside.app).await;
            };
            tokio::task::block_in_place(|| handle.block_on(edit));
        }));
        stage.save(id, "Chữ cũ").await;
        assert_eq!(stage.robot.take().len(), 1);
        stage.wait(Duration::from_secs(31)).await;
        let calls = stage.robot.take();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].data.contains("Chữ mới"));
        assert_eq!(titles(&stage.app, "ada", "").await, ["Chữ mới XẤU"]);
        assert!(stage.checks().await.iter().all(|row| row.due_at.is_none()));
    })
    .await
    .unwrap();
}

/// Nhiều job cùng đi một hàng chờ (job cũ tưởng đã mất): mỗi bản ghi vẫn chỉ gọi, chỉ trả tiền, một lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_job_cung_luc_chi_goi_mot_lan() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        stage.turn_on(json!({})).await;
        settle(&stage.app).await;
        for n in 0..8 {
            let id = stage.shelf.put(&stage.tenant, root(&stage.app), &format!("Món {n} XẤU"));
            saved(&stage.tenant, id).await;
        }
        deliver(&stage.app).await;
        stage.app.clock().advance(Duration::from_secs(31));
        let service = stage.app.api::<crate::service::ModerationService>().unwrap();
        let at = stage.row().await.job_at.unwrap().as_unix_micros();
        let runs = (0..4).map(|_| {
            let (service, tenant) = (service.clone(), stage.tenant.clone());
            let clock = stage.app.clock().clone();
            tokio::spawn(async move { clock.run(service.run_ai(&tenant, at)).await })
        });
        for run in runs.collect::<Vec<_>>() {
            run.await.unwrap().unwrap();
        }
        settle(&stage.app).await;
        assert_eq!(stage.robot.take().len(), 8);
        assert_eq!(titles(&stage.app, "ada", "").await.len(), 8);
        assert_eq!(stage.row().await.used, 8);
    })
    .await
    .unwrap();
}

/// Bấm tắt đúng lúc job đã nhận bản ghi mà chưa gọi: không lượt nào đi thêm.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tat_trong_luc_dang_chuan_bi_thi_khong_goi() {
    TestDatabase::run(async |test| {
        let stage = Arc::new(stage(test).await);
        stage.turn_on(json!({})).await;
        let id = stage.shelf.put(&stage.tenant, root(&stage.app), "Món XẤU");
        saved(&stage.tenant, id).await;
        settle(&stage.app).await;
        stage.app.clock().advance(Duration::from_secs(31));
        let (inside, handle) = (stage.clone(), tokio::runtime::Handle::current());
        stage.shelf.after_next_load(move |_| {
            let off = async { ok(&inside.app, "ada", "POST", "/ai/turn-off", None).await };
            tokio::task::block_in_place(|| handle.block_on(off));
        });
        settle(&stage.app).await;
        assert!(stage.robot.take().is_empty());
        let status = stage.status().await;
        // Đang tắt thì không kể việc nào là đang chờ, nhưng nó vẫn còn đó: bật lại là được làm.
        assert_eq!((&status["used_today"], &status["waiting"]), (&json!(0), &json!(0)));
        assert_eq!(stage.checks().await.iter().filter(|row| row.due_at.is_some()).count(), 1);
        stage.turn_on(json!({})).await;
        stage.wait(Duration::from_secs(31)).await;
        assert_eq!(stage.robot.take().len(), 1);
    })
    .await
    .unwrap();
}

/// Tắt ảnh, rồi trong lúc AI đang xem phần chữ thì bật ảnh lại và quét lại: phần ảnh không bị coi là đã chờ rồi mà bỏ quên.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bat_lai_anh_trong_luc_ai_dang_xem_chu() {
    TestDatabase::run(async |test| {
        let stage = Arc::new(stage(test).await);
        stage.turn_on(json!({"pictures": true})).await;
        settle(&stage.app).await;
        let (id, file) = (stage.shelf.put(&stage.tenant, root(&stage.app), "Bình"), Uuid::now_v7());
        let key = format!("shop.item:{id}");
        stage.drawer.0.lock().unwrap().push((key, file, "image/png", vec![1]));
        stage.shelf.edit(&stage.tenant, id, |record| record.picture("photo", file));
        saved(&stage.tenant, id).await;
        settle(&stage.app).await;
        ok(&stage.app, "ada", "PUT", "/ai", Some(settings(json!({"accept_notice": null})))).await;
        let (inside, handle) = (stage.clone(), tokio::runtime::Handle::current());
        *stage.robot.during.lock().unwrap() = Some(Box::new(move || {
            let again = async {
                inside.turn_on(json!({"pictures": true})).await;
                // Lượt quét lại đi qua bản ghi này đúng lúc đó.
                saved(&inside.tenant, id).await;
                deliver(&inside.app).await;
            };
            tokio::task::block_in_place(|| handle.block_on(again));
        }));
        stage.wait(Duration::from_secs(31)).await;
        stage.wait(Duration::from_secs(31)).await;
        let calls = stage.robot.take();
        assert_eq!(calls[0].images, 0);
        assert_eq!(calls.iter().map(|call| call.images).sum::<usize>(), 1);
        assert_eq!(only(&stage.app).await["ai_matches"][0]["picture_file_id"], json!(file));
        assert!(stage.checks().await.iter().all(|row| row.due_at.is_none()));
    })
    .await
    .unwrap();
}
