//! Khai trường cho bộ quét nội dung: đủ mọi trường nhập thật, và mọi trường khai là quét đều nạp ra được.

use autoxide_kernel::unstable::content::Want;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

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
        assert_eq!(app.undeclared_content("menus"), Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nap_du_moi_truong_da_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let file = upload_png(&app).await;
        let menu = json!({"name": "Menu chính", "location": "header", "locale": "vi"});
        let made = app.post("/api/v1/menus").token("ada").json(menu).send().await.unwrap();
        let menu = made.json()["data"]["id"].as_str().unwrap().to_owned();
        let uri = format!("/api/v1/menus/{menu}/items");
        let item = json!({"label": "Bếp", "url": "/bep", "badge": {"text": "-50%", "tone": "sale"},
            "feature": {"title": "Bộ mới", "summary": "Đủ cỡ", "image_file_id": file}});
        let item = app.post(&uri).token("ada").header("if-match", "*").json(item);
        let item = item.send().await.unwrap();
        assert!(item.status_code().is_success(), "{}", item.text());
        let tenant = app.default_tenant();
        let missing = app.unloaded_content(&tenant, "menus").await.unwrap();
        assert_eq!(missing, Vec::<String>::new());
        let ids = [uuid::Uuid::try_parse(&menu).unwrap()];
        let contents = app.modules().contents();
        let found = contents.load(&tenant, "menus.menu", &ids, Want::Texts).await.unwrap();
        assert_eq!(found[0].title, "Menu chính");
    })
    .await
    .unwrap();
}
