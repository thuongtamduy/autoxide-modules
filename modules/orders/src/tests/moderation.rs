//! Khai trường cho `moderation`: đủ mọi trường nhập thật, và không trường nào được quét.

use ::moderation::api::Source as _;
use ::moderation::api::testing::undeclared;

use super::*;
use crate::moderation::Declared;

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        let document = serde_json::to_value(app.openapi()).unwrap();
        assert_eq!(undeclared(&document, "orders", &[&Declared]), Vec::<String>::new());
        assert!(Declared.kinds().is_empty());
    })
    .await
    .unwrap();
}
