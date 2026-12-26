//! Bộ quét nội dung: trường nhập nào cũng đã khai, và không trường nào được gửi đi quét.

use super::*;

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        assert_eq!(app.undeclared_content("shipping"), Vec::<String>::new());
        let contents = app.modules().contents();
        assert!(!contents.kinds().any(|kind| kind.key().starts_with("shipping.")));
    })
    .await
    .unwrap();
}
