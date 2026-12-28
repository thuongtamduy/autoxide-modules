//! Đích của chuyển hướng gõ sẵn tiền tố ngôn ngữ (`/en/a`): cùng một địa chỉ với `/a` ở bản tiếng Anh, khi lưu, khi trả và khi chặn vòng.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use crate::org_public_tests::fetch_json;
use crate::org_tests::{app, call, id, made};
use crate::redirects::Redirect;

/// Chuyển hướng ở ngôn ngữ không mặc định mà đích gõ sẵn tiền tố ngôn ngữ (`/en/a`) trỏ về CHÍNH nó là vòng: không chặn thì người đọc
/// `/en/a` bị dẫn tới `/en/a` mãi.
#[tokio::test]
async fn vong_qua_dich_go_san_tien_to_ngon_ngu() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        // Đối chứng: cùng vòng đó, đích gõ không có tiền tố, thì bị chặn.
        let plain = json!({"locale": "en", "from_path": "/a", "to_url": "/a"});
        let (status, body) = call(&app, "POST", "/redirects", "boss", Some(plain)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("content.redirect_loop"))
        );
        // Đối chứng: đích gõ sẵn tiền tố tới một trang khác là hợp lệ, và `href` không bị thêm tiền tố lần nữa.
        let good = json!({"locale": "en", "from_path": "/x", "to_url": "/en/y"});
        let (status, body) = call(&app, "POST", "/redirects", "boss", Some(good)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (_, moved) = fetch_json(&app, "/resolve?path=/en/x").await;
        assert_eq!(moved["data"]["redirect"]["href"], "/en/y", "{moved}");

        let own = json!({"locale": "en", "from_path": "/a", "to_url": "/en/a"});
        let (status, body) = call(&app, "POST", "/redirects", "boss", Some(own)).await;
        let (_, moved) = fetch_json(&app, "/resolve?path=/en/a").await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("content.redirect_loop")),
            "người đọc /en/a được dẫn tới: {}",
            moved["data"]["redirect"]
        );
    })
    .await
    .unwrap();
}

/// Như trên, qua hai chuyển hướng: `/b` → `/en/a` rồi `/a` → `/b`.
#[tokio::test]
async fn vong_hai_buoc_qua_dich_go_san_tien_to_ngon_ngu() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        // Đối chứng: cùng hai bước, đích không gõ tiền tố.
        made(
            &app,
            "/redirects",
            "boss",
            json!({"locale": "en", "from_path": "/d", "to_url": "/c"}),
        )
        .await;
        let back = json!({"locale": "en", "from_path": "/c", "to_url": "/d"});
        let (status, body) = call(&app, "POST", "/redirects", "boss", Some(back)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("content.redirect_loop"))
        );

        made(
            &app,
            "/redirects",
            "boss",
            json!({"locale": "en", "from_path": "/b", "to_url": "/en/a"}),
        )
        .await;
        let back = json!({"locale": "en", "from_path": "/a", "to_url": "/b"});
        let (status, body) = call(&app, "POST", "/redirects", "boss", Some(back)).await;
        let mut seen = vec!["/en/a".to_owned()];
        for _ in 0..4 {
            let (_, moved) =
                fetch_json(&app, &format!("/resolve?path={}", seen.last().unwrap())).await;
            match moved["data"]["redirect"]["href"].as_str() {
                Some(next) => seen.push(next.to_owned()),
                None => break,
            }
        }
        assert_eq!(status, StatusCode::CONFLICT, "{body}; người đọc đi: {seen:?}");
    })
    .await
    .unwrap();
}

/// Lưu và trả một dạng: không kèm tiền tố của chính ngôn ngữ đó, giữ query. Đích ở ngôn ngữ khác, và URL ngoài, giữ nguyên.
#[tokio::test]
async fn dich_go_san_tien_to_ngon_ngu_luu_mot_dang() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        for (locale, from, to, saved, href) in [
            ("en", "/a", "/en/y?x=1", "/y?x=1", "/en/y?x=1"),
            ("en", "/b", "/en", "/", "/en/"),
            ("en", "/c", "/en//evil.example/x", "/evil.example/x", "/en/evil.example/x"),
            (
                "en",
                "/d",
                "https://example.com/en/y",
                "https://example.com/en/y",
                "https://example.com/en/y",
            ),
            ("vi", "/a", "/vi/y", "/y", "/y"),
            ("vi", "/b", "/en/y", "/en/y", "/en/y"),
        ] {
            let body = json!({"locale": locale, "from_path": from, "to_url": to});
            let made = made(&app, "/redirects", "boss", body).await;
            assert_eq!(made["to_url"], saved, "{to}");
            let (_, moved) =
                fetch_json(&app, &format!("/resolve?locale={locale}&path={from}")).await;
            assert_eq!(moved["data"]["redirect"]["href"], href, "{to}: {moved}");
            assert_eq!(moved["data"]["redirect"]["location"], saved, "{to}: {moved}");
        }
        // Sửa đích, hay chỉ sửa ngôn ngữ, thì cũng vậy.
        let body = json!({"locale": "en", "from_path": "/s", "to_url": "/t"});
        let uri = format!("/redirects/{}", id(&made(&app, "/redirects", "boss", body).await));
        let own = json!({"to_url": "/en/s"});
        let (status, body) = call(&app, "PATCH", &uri, "boss", Some(own)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("content.redirect_loop"))
        );
        let body = json!({"locale": "vi", "from_path": "/l", "to_url": "/en/l"});
        let uri = format!("/redirects/{}", id(&made(&app, "/redirects", "boss", body).await));
        let (status, body) = call(&app, "PATCH", &uri, "boss", Some(json!({"locale": "en"}))).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("content.redirect_loop"))
        );
    })
    .await
    .unwrap();
}

/// Dòng ghi từ trước còn mang tiền tố trong đích: vẫn dẫn đúng, và vẫn được tính khi chặn vòng, đi xuôi lẫn đi ngược.
#[tokio::test]
async fn dong_cu_mang_tien_to_ngon_ngu_van_chan_vong() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let old = async |from: &str, to: &str| {
            let body = json!({"locale": "en", "from_path": from, "to_url": "/tam"});
            let made: uuid::Uuid =
                id(&made(&app, "/redirects", "boss", body).await).parse().unwrap();
            let tenant = app.default_tenant();
            let write = tenant.db().begin_write().await.unwrap();
            let update = write.update::<Redirect>().set(Redirect::TO_URL, Some(to.to_owned()));
            let update = update.set(Redirect::TO_PATH, Some(to.to_owned()));
            assert_eq!(update.filter(Redirect::ID.eq(made)).exec().await.unwrap(), 1);
            write.commit().await.unwrap();
        };
        old("/b", "/en/a").await;
        let (_, moved) = fetch_json(&app, "/resolve?path=/en/b").await;
        assert_eq!(moved["data"]["redirect"]["href"], "/en/a", "{moved}");
        assert_eq!(moved["data"]["redirect"]["location"], "/a", "{moved}");
        let back = json!({"locale": "en", "from_path": "/a", "to_url": "/b"});
        let (status, body) = call(&app, "POST", "/redirects", "boss", Some(back)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("content.redirect_loop"))
        );
        // Đi ngược: /1 → /2 → /3 → /4 → /5 (dòng cũ), nối thêm hai bước nữa là quá dài.
        for step in 1..5 {
            old(&format!("/{step}"), &format!("/en/{}", step + 1)).await;
        }
        let next = json!({"locale": "en", "from_path": "/5", "to_url": "/6"});
        made(&app, "/redirects", "boss", next).await;
        let far = json!({"locale": "en", "from_path": "/6", "to_url": "/7"});
        let (status, body) = call(&app, "POST", "/redirects", "boss", Some(far)).await;
        let code = body["code"].as_str();
        assert_eq!((status, code), (StatusCode::CONFLICT, Some("content.redirect_chain_too_long")));
    })
    .await
    .unwrap();
}
