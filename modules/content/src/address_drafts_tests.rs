//! `GET /content/addresses` và `/addresses/check` không nói tới trang người gọi không đọc được.

use autoxide_testkit::TestDatabase;
use serde_json::json;

use crate::org_public_tests::set;
use crate::org_tests::{app, call, entry, id};
use crate::support_tests::deliver;

/// Trang nháp ở nút TRÊN: người của nhánh A không đọc được nó (404), nên `check` và `GET /addresses` không nói ID của nó. Đang đăng thì nói có trang ở đó, vẫn không kèm ID.
#[tokio::test]
async fn khong_lo_trang_nhap_cua_nut_tren() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}}).to_string();
        set(&app, "content.sites", &sites).await;
        let page = id(&entry(&app, "boss", None, "page", "Ra mắt", "ra-mat").await);
        let (status, answer) = call(&app, "GET", &format!("/entries/{page}"), "north", None).await;
        assert_eq!(status.as_u16(), 404, "người của nhánh A không đọc được trang này: {answer}");
        let mut leaks = Vec::new();
        let body = json!({"site": "a", "post_prefix": "/ra-mat"});
        let (status, answer) = call(&app, "POST", "/addresses/check", "north", Some(body)).await;
        if answer.to_string().contains(&page) {
            leaks.push(format!("check: {status} {answer}"));
        }
        set(&app, "content.post_prefix", "/ra-mat").await;
        deliver(&app).await;
        let (_, answer) = call(&app, "GET", "/addresses", "north", None).await;
        if answer.to_string().contains(&page) {
            leaks.push(format!("GET: {}", answer["data"]["websites"][0]["problems"]));
        }
        assert!(leaks.is_empty(), "{leaks:#?}");
        assert!(!answer.to_string().contains("prefix_is"), "trang nháp: {answer}");
    })
    .await
    .unwrap();
}
