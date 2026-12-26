//! Khai trường cho bộ quét nội dung: đủ mọi trường nhập thật, và không trường nào được quét.

use super::*;

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        assert_eq!(app.undeclared_content("customers"), Vec::<String>::new());
        let contents = app.modules().contents();
        assert!(!contents.kinds().any(|kind| kind.key().starts_with("customers.")));
    })
    .await
    .unwrap();
}
