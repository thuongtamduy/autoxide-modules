//! `files` hỏng đúng lúc hỏi "ảnh còn công khai không".
use autoxide_kernel::time::Duration;

use super::ai_scan::stage;
use super::*;

#[tokio::test]
async fn files_hong_luc_hoi_thi_khong_gui_va_lam_lai() {
    // Hỏng ở lần hỏi thứ nhất (trước khi đọc ảnh), rồi ở lần thứ hai (ngay trước khi gửi).
    for plan in [vec![true], vec![false, true]] {
        TestDatabase::run(async |test| {
            let stage = stage(test).await;
            let id = stage.shelf.put(&stage.tenant, root(&stage.app), "Bình giữ nhiệt");
            let file = Uuid::now_v7();
            let sheet = (format!("shop.item:{id}"), file, "image/png", vec![1]);
            stage.drawer.0.lock().unwrap().push(sheet);
            stage.shelf.edit(&stage.tenant, id, |record| record.picture("photo", file));
            stage.turn_on(json!({"pictures": true})).await;
            stage.drawer.3.lock().unwrap().extend(plan.clone());
            stage.app.clock().advance(Duration::from_secs(31));
            // Job hỏng thì core xếp chạy lại; đi tới khi nó xong.
            for _ in 0..40 {
                let _ = stage.app.run_jobs().await;
                let _ = stage.app.deliver_events().await;
                let left = stage.drawer.3.lock().unwrap().len();
                let calls = stage.robot.calls.lock().unwrap().len();
                if left == 0 && calls > 0 {
                    break;
                }
                stage.app.clock().advance(Duration::from_mins(5));
            }
            let calls = stage.robot.take();
            assert_eq!(calls.iter().map(|call| call.images).collect::<Vec<_>>(), [1], "{plan:?}");
        })
        .await
        .unwrap();
    }
}
