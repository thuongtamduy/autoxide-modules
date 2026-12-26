//! Khai trường cho bộ quét nội dung: đủ mọi trường nhập thật, và mọi trường khai là quét đều nạp ra được.

use autoxide_kernel::unstable::content::Want;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::plain;

async fn app(test: &TestDatabase) -> TestApp {
    let ada = ["engage.newsletter.read", "engage.newsletter.manage"];
    crate::tests::builder(test).user("ada", 0xada, &ada).build().await.unwrap()
}

async fn made(app: &TestApp, uri: &str, body: Value) -> String {
    let uri = format!("/api/v1/engage/newsletter/{uri}");
    let answer = app.post(&uri).token("ada").json(body).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
    answer.json()["data"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        assert_eq!(app.undeclared_content("engage"), Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nap_du_moi_truong_da_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let list = json!({"key": "tin", "name": "Tin tuần", "description": "Mỗi thứ hai", "locale": "vi",
            "consent_text": "Tôi đồng ý nhận tin."});
        let list = made(&app, "lists", list).await;
        let campaign = json!({"list_id": list, "subject": "Hàng mới", "body_text": "Chữ thuần",
            "body_html": "<p>Chữ <b>đậm</b></p>"});
        let campaign = made(&app, "campaigns", campaign).await;
        let tenant = app.default_tenant();
        let missing = app.unloaded_content(&tenant, "engage").await.unwrap();
        assert_eq!(missing, Vec::<String>::new());
        let ids = [uuid::Uuid::try_parse(&campaign).unwrap()];
        let contents = app.modules().contents();
        let found = contents.load(&tenant, "engage.newsletter_campaign", &ids, Want::Texts).await;
        let texts: Vec<&str> = found.as_ref().unwrap()[0].texts.iter().map(|text| text.text.trim()).collect();
        assert_eq!(texts, ["Hàng mới", "Chữ thuần", "Chữ đậm"]);
    })
    .await
    .unwrap();
}

#[test]
fn chu_trong_thu_html() {
    let html = "<p>Mua thu<b>ốc</b> lá</p><p>a &amp; b<br>c</p><img alt=\"ảnh > pod\" src=\"https://example.com/x\"><td>d</td>";
    let lines = plain(html);
    let lines: Vec<&str> = lines.lines().filter(|line| !line.trim().is_empty()).collect();
    assert_eq!(lines, ["Mua thuốc lá", "a & b", "c", "ảnh > pod", "d"]);
    assert_eq!(plain("a < b"), "a ");
}
