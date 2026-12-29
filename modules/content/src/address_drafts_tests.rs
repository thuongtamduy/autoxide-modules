//! Bản nháp và tiền tố địa chỉ: `GET /content/addresses` và `/addresses/check` không nói tới trang người gọi không đọc được; bản nháp có từ
//! trước tiền tố không đăng vào đó được.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::org_public_tests::{fetch_json, set};
use crate::org_tests::{app, call, entry, id, made, publish};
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

async fn child(app: &TestApp, org: Value, parent: &str, slug: &str) -> String {
    let body = json!({"kind": "page", "locale": "vi", "title": "Trang con", "slug": slug, "parent_id": parent, "org_id": org});
    id(&made(app, "/entries", "boss", body).await)
}

/// Bản nháp trang ở `/tin` có từ trước khi khách đặt tiền tố bài viết `/tin` (lưu cài đặt không vướng bản nháp): đăng trang đó hay
/// trang con của nó thì bị từ chối, vì chúng sẽ che bài viết đang đăng ở cùng địa chỉ.
#[tokio::test]
async fn dang_ban_nhap_vao_tien_to_khong_duoc_che_bai() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let root = json!(tree.root.as_uuid());
        let page = id(&entry(&app, "boss", Some(tree.root), "page", "Tin", "tin").await);
        let below = child(&app, root.clone(), &page, "ra-mat").await;
        set(&app, "content.post_prefix", "/tin").await;
        let post = id(&entry(&app, "boss", Some(tree.root), "post", "Bài ra mắt", "ra-mat").await);
        publish(&app, "boss", &post).await;
        let (status, before) = fetch_json(&app, "/resolve?locale=vi&path=/tin/ra-mat").await;
        assert_eq!((status, &before["data"]["entry"]["id"]), (StatusCode::OK, &json!(post)), "{before}");
        // Đối chứng: TẠO trang ở đó thì bị chặn.
        let again = json!({"kind": "page", "locale": "vi", "title": "Khác", "slug": "khac", "parent_id": page, "org_id": root});
        let (status, body) = call(&app, "POST", "/entries", "boss", Some(again)).await;
        assert_eq!(body["code"], "content.path_is_prefix", "{status} {body}");

        for one in [&page, &below] {
            let uri = format!("/entries/{one}/publish");
            let (status, body) = call(&app, "POST", &uri, "boss", None).await;
            assert!(status.is_client_error(), "{status} {body}");
        }
        let (status, body) =
            call(&app, "POST", &format!("/entries/{page}/publish"), "boss", None).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("content.path_is_prefix"))
        );
        let (_, after) = fetch_json(&app, "/resolve?locale=vi&path=/tin/ra-mat").await;
        assert_eq!(after["data"]["entry"]["id"], json!(post), "{after}");
        // Đổi slug ra khỏi tiền tố thì đăng được cả hai.
        let moved = json!({"slug": "tin-khac"});
        let (status, body) =
            call(&app, "PATCH", &format!("/entries/{page}"), "boss", Some(moved)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        publish(&app, "boss", &page).await;
        publish(&app, "boss", &below).await;
        let (_, found) = fetch_json(&app, "/resolve?locale=vi&path=/tin-khac/ra-mat").await;
        assert_eq!(found["data"]["entry"]["id"], json!(below), "{found}");
    })
    .await
    .unwrap();
}

/// Đăng lại trang cha ở slug mới thì trang con đang đăng đi theo: trang con sẽ rơi vào một tiền tố (đặt sau khi slug được đổi) thì cả
/// lệnh bị từ chối.
#[tokio::test]
async fn trang_con_di_theo_khong_roi_vao_tien_to() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let root = json!(tree.root.as_uuid());
        let page = id(&entry(&app, "boss", Some(tree.root), "page", "Cũ", "cu").await);
        let below = child(&app, root, &page, "muc").await;
        publish(&app, "boss", &page).await;
        publish(&app, "boss", &below).await;
        let renamed = json!({"slug": "tin"});
        let uri = format!("/entries/{page}");
        let (status, body) = call(&app, "PATCH", &uri, "boss", Some(renamed)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        set(&app, "content.category_prefix", "/tin/muc").await;
        let (status, body) = call(&app, "POST", &format!("{uri}/publish"), "boss", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            (&body["code"], body["detail"].as_str().unwrap().contains("/tin/muc")),
            (&json!("content.path_is_prefix"), true),
            "{body}"
        );
        let (status, _) = fetch_json(&app, "/resolve?locale=vi&path=/cu/muc").await;
        assert_eq!(status, StatusCode::OK, "không đổi gì");
    })
    .await
    .unwrap();
}
