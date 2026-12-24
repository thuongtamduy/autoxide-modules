//! Test ảnh riêng cho màn nhỏ của banner (`mobile_image_file_id`) với module `files` thật của core: kiểm, gắn, gỡ như ảnh
//! chính; công khai rơi về ảnh chính; tool MCP; nhãn AI; cách ly khách. Chạy trên SQLite và PostgreSQL.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

use crate::banners_tests::{PNG, app, attached, banner, call, field_codes, placement, set, upload};
use crate::images_tests;

const CREATE: &str = "/api/v1/content/placements/home.hero/banners";
const ADA: u128 = 0xada;

#[tokio::test]
async fn kiem_gan_va_go_nhu_anh_chinh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        placement(&app, "ada", "home.hero", "Trang chủ").await;
        let png = async |who: &str, name: &str| upload(&app, who, name, "image/png", PNG).await;
        let (main, phone, other) =
            (png("ada", "a.png").await, png("ada", "b.png").await, png("ada", "c.png").await);
        let eves = png("eve", "e.png").await;
        let text = upload(&app, "ada", "a.txt", "text/plain", b"hello").await;
        for (image, mobile, expected) in [
            (json!(main), &eves, vec!["mobile_image_file_id:not_found"]),
            (json!(main), &text, vec!["mobile_image_file_id:not_image"]),
            (json!(text), &eves, vec!["image_file_id:not_image", "mobile_image_file_id:not_found"]),
            (Value::Null, &phone, vec!["mobile_image_file_id:needs_image"]),
        ] {
            let body =
                json!({"title": "A", "image_file_id": image, "mobile_image_file_id": mobile});
            let (status, problem, _) = call(&app, "POST", "ada", CREATE, "", Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(field_codes(&problem), expected);
        }

        let body = json!({"title": "A", "image_file_id": main, "mobile_image_file_id": phone});
        let id = banner(&app, "ada", "home.hero", body).await;
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&main, &phone]));
        let uri = format!("/api/v1/content/banners/{id}");
        let (_, read, _) = call(&app, "GET", "bob", &uri, "", None).await;
        assert_eq!(read["data"]["mobile_image_file_id"], json!(phone));

        // Mỗi bước: ảnh chính, ảnh màn nhỏ sau khi sửa; tập file còn gắn đúng bằng tập đang dùng.
        for (who, image, mobile) in [
            // `cam` không có quyền nào trên file: giữ nguyên ảnh, kể cả đổi chỗ hai ảnh, thì không kiểm lại.
            ("cam", Some(&main), Some(&phone)),
            ("cam", Some(&phone), Some(&main)),
            ("ada", Some(&phone), Some(&other)),
            ("ada", Some(&phone), Some(&phone)),
            ("ada", Some(&phone), None),
            ("ada", Some(&main), Some(&other)),
            ("ada", None, None),
            ("ada", Some(&main), Some(&other)),
        ] {
            let body =
                json!({"title": who, "image_file_id": image, "mobile_image_file_id": mobile});
            let (status, saved, _) = call(&app, "PUT", who, &uri, "*", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{saved}");
            assert_eq!(saved["data"]["mobile_image_file_id"], json!(mobile));
            let used: Vec<&str> = image.into_iter().chain(mobile).map(String::as_str).collect();
            assert_eq!(attached(&app, &tenant, &id).await, set(&used));
        }
        // Lệnh hỏng (phiên bản cũ, ảnh sai) không đổi liên kết nào.
        let body = json!({"title": "B", "image_file_id": main, "mobile_image_file_id": phone});
        let (status, _, _) = call(&app, "PUT", "ada", &uri, "\"1\"", Some(body)).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let body = json!({"title": "B", "image_file_id": phone, "mobile_image_file_id": eves});
        let (status, _, _) = call(&app, "PUT", "ada", &uri, "*", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&main, &other]));
        let (status, _, _) = call(&app, "DELETE", "ada", &uri, "*", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(attached(&app, &tenant, &id).await, set(&[]));
    })
    .await
    .unwrap();
}

/// Endpoint công khai: `mobile_image_url` là ảnh màn nhỏ khi nó công khai, không thì ảnh chính; vẫn một câu hỏi địa chỉ ảnh.
#[tokio::test]
async fn cong_khai_roi_ve_anh_chinh() {
    TestDatabase::run(async |test| {
        let app = images_tests::app(test).await;
        placement(&app, "ada", "home.hero", "Trang chủ").await;
        let main = images_tests::image(&app, "chinh.png").await;
        let phone = images_tests::image(&app, "dien-thoai.png").await;
        let body = json!({"title": "Có", "image_file_id": main, "mobile_image_file_id": phone});
        banner(&app, "ada", "home.hero", body).await;
        banner(&app, "ada", "home.hero", json!({"title": "Không", "image_file_id": main})).await;
        banner(&app, "ada", "home.hero", json!({"title": "Chữ"})).await;
        let shown = async || {
            let page = images_tests::public(&app, "/placements/home.hero?locale=vi").await;
            page["banners"].as_array().unwrap().clone()
        };
        let has = |url: &Value, file: &str| url.as_str().is_some_and(|url| url.contains(file));

        let rows = shown().await;
        assert_eq!(rows[0]["mobile_image_file_id"], json!(phone));
        assert_eq!(
            (&rows[0]["image_url"], &rows[0]["mobile_image_url"]),
            (&Value::Null, &Value::Null)
        );
        images_tests::set_public(&app, "ada", &main, true).await;
        let rows = shown().await;
        for row in &rows[..2] {
            assert!(has(&row["mobile_image_url"], &main), "{row}");
        }
        assert_eq!(rows[1]["mobile_image_file_id"], Value::Null);
        assert_eq!(rows[2]["mobile_image_url"], Value::Null);
        images_tests::set_public(&app, "ada", &phone, true).await;
        let rows = shown().await;
        assert!(has(&rows[0]["mobile_image_url"], &phone) && has(&rows[0]["image_url"], &main));
        assert!(images_tests::downloads(&app, &rows[0]["mobile_image_url"]).await);
        assert!(has(&rows[1]["mobile_image_url"], &main));

        let uri = "/api/v1/content/public/placements/home.hero?locale=vi";
        let (_, statements) = app.statements(app.get(uri).send()).await;
        let files = statements.iter().filter(|sql| sql.contains("files_file")).count();
        assert_eq!(files, 1, "{statements:#?}");
    })
    .await
    .unwrap();
}

/// Tool MCP nhận ảnh màn nhỏ; agent chỉ đổi mỗi ảnh đó cũng làm banner mang nhãn `ai_generated`.
#[tokio::test]
async fn tool_va_nhan_ai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        placement(&app, "ada", "home.hero", "Trang chủ").await;
        let main = upload(&app, "ada", "a.png", "image/png", PNG).await;
        let phone = upload(&app, "ada", "b.png", "image/png", PNG).await;
        let id =
            banner(&app, "ada", "home.hero", json!({"title": "A", "image_file_id": main})).await;
        let ada = app.mcp("ada").await.unwrap();
        let mut args = json!({"id": id, "version": "*", "title": "A", "image_file_id": main});
        let same = ada.call_tool(tool("content.update_banner", args.clone())).await.unwrap();
        assert_eq!(same.structured_content.unwrap()["data"]["ai_label"], "none", "không đổi gì");
        args["mobile_image_file_id"] = json!(phone);
        let done = ada.call_tool(tool("content.update_banner", args)).await.unwrap();
        let done = done.structured_content.clone().unwrap_or_else(|| panic!("{done:?}"));
        assert_eq!(done["data"]["mobile_image_file_id"], json!(phone));
        assert_eq!(done["data"]["ai_label"], "ai_generated");
        let args = json!({"key": "home.hero", "title": "B", "image_file_id": main,
            "mobile_image_file_id": phone});
        let made = ada.call_tool(tool("content.create_banner", args)).await.unwrap();
        let made = made.structured_content.clone().unwrap_or_else(|| panic!("{made:?}"));
        assert_eq!(made["data"]["mobile_image_file_id"], json!(phone));
    })
    .await
    .unwrap();
}

/// Ảnh của khách khác: như file không có, và không để lại liên kết nào ở banner.
#[tokio::test]
async fn khong_dung_duoc_anh_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let rights = ["content.read", "content.placements.manage", "files.upload"];
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant("neighbour")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &rights)
            .user_in("neighbour", "token-neighbour", ADA, &rights)
            .user_in("own", "token-own", ADA, &rights)
            .module(autoxide_files::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let theirs = upload(&app, "token-shared", "a.png", "image/png", PNG).await;
        for (slug, who) in [("neighbour", "token-neighbour"), ("own", "token-own")] {
            placement(&app, who, "home.hero", "Trang chủ").await;
            let mine = upload(&app, who, "b.png", "image/png", PNG).await;
            let id =
                banner(&app, who, "home.hero", json!({"title": "A", "image_file_id": mine})).await;
            let uri = format!("/api/v1/content/banners/{id}");
            let body = json!({"title": "A", "image_file_id": mine, "mobile_image_file_id": theirs});
            let (status, problem, _) = call(&app, "PUT", who, &uri, "*", Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(field_codes(&problem), ["mobile_image_file_id:not_found"]);
            let tenant = app.tenant(slug).await.unwrap();
            assert_eq!(attached(&app, &tenant, &id).await, set(&[&mine]));
        }
    })
    .await
    .unwrap();
}
