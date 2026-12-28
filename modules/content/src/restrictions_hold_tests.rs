//! Địa chỉ của mục đang bị ẩn vì lý do pháp lý giữ 451 khi chính mục rời đi hay website đổi tiền tố (`restrictions_hold.rs`). Chạy trên SQLite và
//! PostgreSQL.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::org_tests::{call, entry as entry_at, id, publish};
use crate::relocation_tests::{put, term};
use crate::restrictions_public_tests::{app, resolve, restrict};
use crate::support_tests::stored;

async fn go(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    call(app, "POST", uri, "ada", None).await
}

/// Không có ai tranh địa chỉ thì gỡ bài hay đổi tiền tố vẫn trả 451.
#[tokio::test]
async fn khong_ai_tranh_thi_go_va_doi_tien_to_van_451() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let page = id(&entry_at(&app, "ada", None, "page", "Trang", "x").await);
        let post = id(&entry_at(&app, "ada", None, "post", "Bài", "q").await);
        for one in [&page, &post] {
            publish(&app, "ada", one).await;
            restrict(&app, "ada", one).await;
        }
        stored(&app, "ada", "content.post_prefix", "/tin").await;
        for path in ["/x", "/bai-viet/q", "/tin/q"] {
            assert_eq!(resolve(&app, path).await.0.as_u16(), 451, "{path}");
        }
        for one in [&page, &post] {
            let (status, body) = go(&app, &format!("/entries/{one}/unpublish")).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        for path in ["/x", "/tin/q"] {
            assert_eq!(resolve(&app, path).await.0.as_u16(), 451, "sau khi gỡ: {path}");
        }
    })
    .await
    .unwrap();
}

/// Bài viết không tiền tố, trang và bài cùng địa chỉ `/x`, trang (đang thắng) bị ẩn rồi bị gỡ: bài không được hiện ra thay 451.
#[tokio::test]
async fn trang_bi_an_khong_roi_di_de_lo_bai_viet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let page = id(&entry_at(&app, "ada", None, "page", "Trang", "x").await);
        let post = id(&entry_at(&app, "ada", None, "post", "Bài", "x").await);
        publish(&app, "ada", &page).await;
        publish(&app, "ada", &post).await;
        stored(&app, "ada", "content.post_prefix", "/").await;
        restrict(&app, "ada", &page).await;
        assert_eq!(resolve(&app, "/x").await.0.as_u16(), 451);
        for action in ["unpublish", "archive"] {
            let (status, body) = go(&app, &format!("/entries/{page}/{action}")).await;
            let (now, shown) = resolve(&app, "/x").await;
            assert_eq!(
                now.as_u16(),
                451,
                "{action} trả {status} {}: /x nay trả {shown}",
                body["code"]
            );
        }
    })
    .await
    .unwrap();
}

/// Trang từng ở `/x` (chuyển hướng tự động `/x` → `/y`); bài viết không tiền tố đăng ở `/x`, bị ẩn rồi bị gỡ: `/x` không được dẫn đi.
#[tokio::test]
async fn bai_bi_an_khong_roi_di_de_lo_chuyen_huong_cua_trang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let page = id(&entry_at(&app, "ada", None, "page", "Trang", "x").await);
        publish(&app, "ada", &page).await;
        call(&app, "PATCH", &format!("/entries/{page}"), "ada", Some(json!({"slug": "y"}))).await;
        publish(&app, "ada", &page).await;
        stored(&app, "ada", "content.post_prefix", "/").await;
        let post = id(&entry_at(&app, "ada", None, "post", "Bài", "x").await);
        publish(&app, "ada", &post).await;
        assert_eq!(resolve(&app, "/x").await.1["data"]["entry"]["id"], json!(post));
        restrict(&app, "ada", &post).await;
        assert_eq!(resolve(&app, "/x").await.0.as_u16(), 451);
        let (status, body) = go(&app, &format!("/entries/{post}/unpublish")).await;
        let (now, shown) = resolve(&app, "/x").await;
        assert_eq!(now.as_u16(), 451, "gỡ trả {status} {}: /x nay trả {shown}", body["code"]);
    })
    .await
    .unwrap();
}

/// Đổi tiền tố: chuyên mục nhận tiền tố cũ của bài viết, trong khi bài đang bị ẩn.
#[tokio::test]
async fn chuyen_muc_khong_nhan_tien_to_cu_cua_bai_bi_an() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = id(&entry_at(&app, "ada", None, "post", "Bài", "q").await);
        publish(&app, "ada", &post).await;
        let other = id(&entry_at(&app, "ada", None, "post", "Khác", "khac").await);
        publish(&app, "ada", &other).await;
        let root = app.default_tenant().id().as_uuid();
        let category = term(&app, "ada", root, "category", "q", None).await;
        put(&app, "ada", &format!("/entries/{other}/terms"), json!({"term_ids": [category]})).await;
        restrict(&app, "ada", &post).await;
        assert_eq!(resolve(&app, "/bai-viet/q").await.0.as_u16(), 451);
        let mut refused = false;
        for (name, value) in
            [("content.post_prefix", "/tin"), ("content.category_prefix", "/bai-viet")]
        {
            let put = app.put(&format!("/api/v1/kernel/settings/{name}")).token("ada");
            let answer = put.json(json!({"value": value})).send().await.unwrap();
            refused |= !answer.status_code().is_success();
        }
        let (now, shown) = resolve(&app, "/bai-viet/q").await;
        assert_eq!(now.as_u16(), 451, "cài đặt bị từ chối: {refused}; nay trả {shown}");
    })
    .await
    .unwrap();
}
