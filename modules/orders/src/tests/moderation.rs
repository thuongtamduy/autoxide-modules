//! Khai trường cho bộ quét nội dung: đủ mọi trường nhập thật, và không trường nào được quét.

use super::*;

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        assert_eq!(app.undeclared_content("orders"), Vec::<String>::new());
        let contents = app.modules().contents();
        assert!(!contents.kinds().any(|kind| kind.key().starts_with("orders.")));
    })
    .await
    .unwrap();
}
