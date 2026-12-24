//! Ảnh của thứ bị ẩn với module `files` thật.

use autoxide_testkit::TestDatabase;

use super::*;
use crate::tests::closing::{open, settle, shown};
use crate::tests::images::app;
use crate::tests::{id, ok, on_sale, simple};

/// Ẩn thì ảnh đóng ngay, câu trả lời nêu ảnh nào hàng khác còn để mở; sửa ảnh trong lúc ẩn không mở gì; gỡ ẩn thì ảnh đang dùng mở lại, ảnh đã
/// bỏ thì không.
#[tokio::test]
async fn an_thi_dong_anh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (bad, both, new) = (shown(&app).await, shown(&app).await, shown(&app).await);
        let made = on_sale(&app, "ada", simple("Một", "MOT")).await;
        let other = on_sale(&app, "ada", simple("Hai", "HAI")).await;
        let uri = format!("/products/{}", id(&made));
        let put = async |uri: &str, files: Value| {
            ok(&app, "PUT", &format!("{uri}/images"), Some(json!({"file_ids": files}))).await;
        };
        put(&uri, json!([bad.0, both.0])).await;
        put(&format!("/products/{}", id(&other)), json!([both.0])).await;
        let images = [&bad, &both, &new];
        let done = restrict(&app, &uri, complaint()).await;
        assert_eq!(done["visible_images"], json!([{"file_id": both.0, "url": both.1}]));
        assert_eq!(open(&app, &images).await, [false, true, true], "đóng ngay, không chờ job");
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true, true]);
        // Thay ảnh vi phạm trong lúc bị ẩn: ảnh mới của hàng đang bị ẩn cũng đóng.
        put(&uri, json!([new.0])).await;
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true, false]);
        lift(&app, &done).await;
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true, true]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn anh_danh_muc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let picture = shown(&app).await;
        let made = crate::tests::categories::category(&app, "Bếp", None).await;
        let uri = format!("/categories/{made}");
        ok(&app, "PUT", &format!("{uri}/image"), Some(json!({"file_id": picture.0}))).await;
        // Danh mục bên dưới cũng mất trang, nên ảnh của nó đóng theo.
        let below = shown(&app).await;
        let child = crate::tests::categories::category(&app, "Dưới", Some(&made)).await;
        let child = format!("/categories/{child}/image");
        ok(&app, "PUT", &child, Some(json!({"file_id": below.0}))).await;
        settle(&app).await;
        assert_eq!(open(&app, &[&below]).await, [true]);
        let done = restrict(&app, &uri, complaint()).await;
        assert_eq!(open(&app, &[&picture]).await, [false]);
        assert_eq!(done["visible_images"], json!([]));
        // Ẩn rồi hiện bằng cờ thường không mở lại ảnh.
        for visible in [false, true] {
            ok(&app, "PATCH", &uri, Some(json!({"visible": visible}))).await;
            settle(&app).await;
            assert_eq!(open(&app, &[&picture, &below]).await, [false, false]);
        }
        lift(&app, &done).await;
        settle(&app).await;
        assert_eq!(open(&app, &[&picture, &below]).await, [true, true]);
    })
    .await
    .unwrap();
}
