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

/// Nhãn chưa tới ngày hiện thì chưa công khai, dù menu đang hiện.
#[tokio::test]
async fn nhan_chua_toi_ngay_thi_chua_cong_khai() {
    use autoxide_kernel::time::{Duration, Timestamp};
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let menu = json!({"name": "Menu chính", "location": "header", "locale": "vi"});
        let made = app.post("/api/v1/menus").token("ada").json(menu).send().await.unwrap();
        let menu = made.json()["data"]["id"].as_str().unwrap().to_owned();
        let later = Timestamp::now() + Duration::from_days(1);
        for (text, from) in [("nay", None), ("mai", Some(later))] {
            let item = json!({"label": "Bếp", "url": "/bep",
                "badge": {"text": text, "tone": "sale", "from": from}});
            let item = app.post(&format!("/api/v1/menus/{menu}/items")).token("ada").json(item);
            let item = item.header("if-match", "*").send().await.unwrap();
            assert!(item.status_code().is_success(), "{}", item.text());
        }
        let ids = [uuid::Uuid::try_parse(&menu).unwrap()];
        let contents = app.modules().contents();
        let found = contents.load(&app.default_tenant(), "menus.menu", &ids, Want::Texts).await;
        let mut texts = found.unwrap().remove(0).texts;
        texts.retain(|text| text.field == "badge");
        let found: Vec<_> = texts.iter().map(|text| (text.text.as_str(), text.public)).collect();
        assert_eq!(found, [("nay", true), ("mai", false)]);
    })
    .await
    .unwrap();
}
