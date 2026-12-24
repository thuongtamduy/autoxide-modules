//! Test vòng và chuỗi chuyển hướng qua HAI phạm vi (`redirects_chain.rs`): `site` (địa chỉ đầy đủ) và `post` (địa chỉ bài
//! viết, website đọc dưới tiền tố bài viết). Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::db::Queries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::public_tests::{PUBLISHER, act, patch, published};
use crate::redirects::{POSTS, Redirect};

const URI: &str = "/api/v1/content/redirects";

async fn app(test: &TestDatabase) -> TestApp {
    let mut permissions = PUBLISHER.to_vec();
    permissions.push("kernel.settings.manage");
    TestApp::builder(test)
        .user("ada", 0xada, &permissions)
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn prefix(app: &TestApp, value: &str) {
    let uri = "/api/v1/kernel/settings/content.post_prefix";
    let answer = app.put(uri).token("ada").json(json!({"value": value})).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
}

async fn create(app: &TestApp, from: &str, to: &str) -> (StatusCode, Value) {
    let body = json!({"from_path": from, "to_url": to});
    let answer = app.post(URI).token("ada").json(body).send().await.unwrap();
    (answer.status_code(), answer.json())
}

async fn created(app: &TestApp, from: &str, to: &str) -> String {
    let (status, answer) = create(app, from, to).await;
    assert_eq!(status, StatusCode::CREATED, "{from}: {answer}");
    answer["data"]["id"].as_str().unwrap().to_owned()
}

async fn change(app: &TestApp, id: &str, to: &str) -> (StatusCode, Value) {
    let request = app.patch(&format!("{URI}/{id}")).token("ada").header("if-match", "*");
    let answer = request.json(json!({"to_url": to})).send().await.unwrap();
    (answer.status_code(), answer.json())
}

fn assert_refused(answer: (StatusCode, Value), code: &str) {
    assert_eq!(answer.0, StatusCode::CONFLICT, "{}", answer.1);
    assert_eq!(answer.1["code"], code, "{}", answer.1);
}

/// Bài viết ở `from` đổi sang `to`: để lại chuyển hướng tự động phạm vi `post`. Trả (id bài, id chuyển hướng).
async fn renamed(app: &TestApp, from: &str, to: &str) -> (String, String) {
    let id = published(app, "post", "vi", from, from).await;
    patch(app, &id, json!({"slug": to})).await;
    act(app, &id, "publish").await;
    let read = app.default_tenant();
    let row = read
        .db()
        .read()
        .find::<Redirect>()
        .filter(Redirect::SCOPE.eq(POSTS.to_owned()))
        .filter(Redirect::FROM_PATH.eq(format!("/{from}")))
        .one()
        .await
        .unwrap()
        .unwrap();
    (id, row.id.to_string())
}

/// Vòng `site` → `post` → `site` bị chặn dù chuyển hướng nào ghi sau: tạo tay, sửa chuyển hướng của bài viết, đổi nguồn.
#[tokio::test]
async fn chan_vong_qua_hai_pham_vi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (post, auto) = renamed(&app, "x", "y").await;
        // Chuyển hướng tay ở địa chỉ đầy đủ của bài viết, dẫn ngược qua chuyển hướng tự động `/bai-viet/x → /bai-viet/y`.
        assert_refused(create(&app, "/bai-viet/y", "/bai-viet/x").await, "content.redirect_loop");
        created(&app, "/a", "/bai-viet/x").await;
        assert_refused(create(&app, "/bai-viet/y", "/a").await, "content.redirect_loop");
        // Cùng chữ khác không gian địa chỉ: không phải vòng (`/x` của website không phải bài `/bai-viet/x`).
        created(&app, "/y", "/x").await;

        // Chiều ngược lại: chuyển hướng của website có trước, sửa chuyển hướng của bài viết cho thành vòng. Đích `/z` của
        // phạm vi `post` là `/bai-viet/z`.
        created(&app, "/bai-viet/z", "/a").await;
        assert_refused(change(&app, &auto, "/z").await, "content.redirect_loop");
        let (status, answer) = change(&app, &auto, "/khac").await;
        assert_eq!(status, StatusCode::OK, "{answer}");

        // Đi theo từng bước như website: không địa chỉ nào quay vòng, kể cả khi bài đã gỡ.
        act(&app, &post, "unpublish").await;
        for start in ["/a", "/bai-viet/x", "/bai-viet/y", "/bai-viet/z", "/y"] {
            let mut path = start.to_owned();
            for step in 0..=8 {
                assert!(step < 8, "vòng từ {start}");
                let uri = format!("/api/v1/content/public/resolve?locale=vi&path={path}");
                let answer = app.get(&uri).send().await.unwrap().json();
                match answer["data"]["redirect"]["location"].as_str() {
                    Some(next) => path = next.to_owned(),
                    None => break,
                }
            }
        }
    })
    .await
    .unwrap();
}

/// Bài đổi tới địa chỉ đang có chuyển hướng tay của website dẫn ngược về địa chỉ cũ: bài che chuyển hướng đó nên người đọc
/// không quay vòng, và chuyển hướng mới dẫn tới bài vẫn tạo được.
#[tokio::test]
async fn bai_che_chuyen_huong_tay_khong_thanh_vong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        created(&app, "/bai-viet/y", "/bai-viet/x").await;
        let (post, _) = renamed(&app, "x", "y").await;
        created(&app, "/tat", "/bai-viet/y").await;
        for (path, next) in [
            ("/tat", Some("/bai-viet/y")),
            ("/bai-viet/x", Some("/bai-viet/y")),
            ("/bai-viet/y", None),
        ] {
            let uri = format!("/api/v1/content/public/resolve?locale=vi&path={path}");
            let answer = app.get(&uri).send().await.unwrap().json();
            assert_eq!(answer["data"]["redirect"]["location"].as_str(), next, "{answer}");
        }
        // Gỡ bài: địa chỉ cũ thành 410, chuỗi dừng ở đó.
        act(&app, &post, "unpublish").await;
        let uri = "/api/v1/content/public/resolve?locale=vi&path=/bai-viet/x";
        assert_eq!(app.get(uri).send().await.unwrap().status_code(), StatusCode::GONE);
    })
    .await
    .unwrap();
}

/// Độ dài chuỗi tính cả chuyển hướng ở phạm vi kia, cả phía trước lẫn phía sau.
#[tokio::test]
async fn chan_chuoi_dai_qua_hai_pham_vi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, auto) = renamed(&app, "x", "y").await;
        // `/1 → /2 → /3 → /4 → /bai-viet/x → /bai-viet/y`: 5 chuyển hướng, vừa đủ.
        created(&app, "/4", "/bai-viet/x").await;
        created(&app, "/3", "/4").await;
        created(&app, "/2", "/3").await;
        created(&app, "/1", "/2").await;
        assert_refused(create(&app, "/0", "/1").await, "content.redirect_chain_too_long");
        assert_refused(
            create(&app, "/bai-viet/y", "/cuoi").await,
            "content.redirect_chain_too_long",
        );
        created(&app, "/bai-viet/w", "/cuoi").await;
        assert_refused(change(&app, &auto, "/w").await, "content.redirect_chain_too_long");
    })
    .await
    .unwrap();
}

/// Vòng tính theo tiền tố bài viết của khách; không có tiền tố thì hai phạm vi chung một không gian địa chỉ.
#[tokio::test]
async fn vong_theo_tien_to_cua_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        prefix(&app, "/tin/moi").await;
        renamed(&app, "x", "y").await;
        assert_refused(create(&app, "/tin/moi/y", "/tin/moi/x").await, "content.redirect_loop");
        created(&app, "/bai-viet/y", "/bai-viet/x").await;
        prefix(&app, "/").await;
        renamed(&app, "m", "n").await;
        assert_refused(create(&app, "/n", "/m").await, "content.redirect_loop");
    })
    .await
    .unwrap();
}
