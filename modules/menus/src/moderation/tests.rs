//! Khai trường cho `moderation`: đủ mọi trường nhập thật, và mọi trường khai là quét đều nạp ra được.

use autoxide_testkit::{TestApp, TestDatabase};
use moderation::api::testing::{load_all, never_loaded, undeclared};
use serde_json::json;

use super::Declared;
use crate::tests::features::upload_png;

async fn app(test: &TestDatabase) -> TestApp {
    let ada = ["menus.read", "menus.write", "files.upload", "files.share", "files.share_permanent"];
    TestApp::builder(test)
        .user("ada", 0xada, &ada)
        .module(autoxide_files::module())
        .module(content::module())
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let declared = app.api::<Declared>().unwrap();
        let document = serde_json::to_value(app.openapi()).unwrap();
        assert_eq!(undeclared(&document, "menus", &[declared.as_ref()]), Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nap_du_moi_truong_da_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let declared = app.api::<Declared>().unwrap();
        let file = upload_png(&app).await;
        let menu = json!({"name": "Menu chính", "location": "header", "locale": "vi"});
        let made = app.post("/api/v1/menus").token("ada").json(menu).send().await.unwrap();
        let uri = format!("/api/v1/menus/{}/items", made.json()["data"]["id"].as_str().unwrap());
        let item = json!({"label": "Bếp", "url": "/bep", "badge": {"text": "-50%", "tone": "sale"},
            "feature": {"title": "Bộ mới", "summary": "Đủ cỡ", "image_file_id": file}});
        let item = app.post(&uri).token("ada").header("if-match", "*").json(item);
        let item = item.send().await.unwrap();
        assert!(item.status_code().is_success(), "{}", item.text());
        let all = load_all(declared.as_ref(), &app.default_tenant()).await.unwrap();
        assert_eq!(never_loaded(declared.as_ref(), &all), Vec::<String>::new());
        assert_eq!(all[0].1[0].title, "Menu chính");
    })
    .await
    .unwrap();
}
