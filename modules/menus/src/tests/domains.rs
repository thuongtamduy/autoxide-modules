//! Menu công khai nhận ra website qua TÊN MIỀN gắn nút tổ chức khi không gửi `site`; bộ nhớ đệm không trả nhầm menu
//! giữa hai tên miền. Chạy trên SQLite và PostgreSQL.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use super::org::{add, app_with, id, menu};

#[tokio::test]
async fn ten_mien_cua_chi_nhanh_dung_menu_cua_chi_nhanh() {
    TestDatabase::run(async |test| {
        let (app, tree) = app_with(test, "60", |builder, a, b| {
            let builder = builder.domain("default", "www.test");
            builder.domain_on("default", "a.test", a).domain_on("default", "b.test", b)
        })
        .await;
        for (org, label) in [(None, "Chung"), (Some(tree.a), "Của A")] {
            let made = id(&menu(&app, "boss", org, label).await);
            let item = json!({"label": label, "url": "https://example.com"});
            let (status, body) = add(&app, &made, "boss", item).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }

        // Hai lượt: lượt sau đọc từ bộ nhớ đệm. B không có menu riêng nên dùng menu của nút trên.
        for _ in 0..2 {
            for (host, label) in [("www.test", "Chung"), ("a.test", "Của A"), ("b.test", "Chung")]
            {
                let uri = "/api/v1/menus/public/header?locale=vi";
                let answer = app.get(uri).host(host).send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{host}: {}", answer.text());
                assert_eq!(answer.json()["data"]["items"][0]["label"], label, "{host}");
            }
        }
    })
    .await
    .unwrap();
}
