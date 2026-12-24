//! Test của module `menus`: nhóm `public`; hàm giúp ở `mod.rs`.

use super::*;

async fn patch_item(app: &TestApp, menu: &str, item: &str, body: Value) -> TestResponse {
    app.patch(&format!("/api/v1/menus/{menu}/items/{item}"))
        .token("ada")
        .header("if-match", "*")
        .json(body)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn menu_cong_khai_chi_tra_muc_hop_le() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let about = create_published_entry(&app, "Giới thiệu").await;
        let doomed = create_published_entry(&app, "Sắp xoá").await;
        let (_, v) = add_url(&app, &menu, &v, "Cửa hàng", None).await;
        let a = add_item(&app, &menu, &v, json!({"label": "Giới thiệu", "entry_id": about})).await;
        let v = a.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        let d = add_item(&app, &menu, &v, json!({"label": "Sắp xoá", "entry_id": doomed})).await;
        let doomed_item = d.json()["data"]["id"].as_str().unwrap().to_owned();
        let v = d.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        let _ = add_url(&app, &menu, &v, "Con của bài sắp xoá", Some(&doomed_item)).await;

        let uri = "/api/v1/menus/public/header?locale=vi";
        // Không cần đăng nhập.
        let before = app.get(uri).send().await.unwrap();
        assert_eq!(before.status_code(), StatusCode::OK, "{}", before.json());
        let before_body = before.json();
        let data = &before_body["data"];
        assert_eq!(data["location"], "header");
        assert_eq!(data["locale"], "vi");
        assert_eq!(shape(&data["items"]), "Cửa hàng,Giới thiệu,Sắp xoá(Con của bài sắp xoá)");
        assert_eq!(data["items"][0]["href"], "https://example.com/x");
        assert_eq!(data["items"][1]["entry_id"], about);
        assert_eq!(data["items"][1]["href"], "/gioi-thieu");
        // Thân công khai không lộ id menu, thời gian sửa hay người tạo.
        let text = before.text();
        for secret in [menu.as_str(), "created_at", "updated_at", "created_by", "version"] {
            assert!(!text.contains(secret), "thân công khai lộ `{secret}`: {text}");
        }
        // Cache: `Cache-Control` công khai + ETag; gửi lại ETag thì 304.
        assert!(
            before.header("cache-control").starts_with("public"),
            "{}",
            before.header("cache-control")
        );
        let etag = before.header("etag").to_owned();
        assert!(!etag.is_empty());
        let same = app.get(uri).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(same.status_code(), StatusCode::NOT_MODIFIED);
        // Người đã đăng nhập không bao giờ nhận `public` (không để CDN giữ bản có phiên).
        let signed = app.get(uri).token("bob").send().await.unwrap();
        assert!(
            !signed.header("cache-control").contains("public"),
            "{}",
            signed.header("cache-control")
        );

        // Xoá bài: mục trỏ tới nó biến mất kèm mục con, ETag đổi.
        let removed = app
            .delete(&format!("/api/v1/content/entries/{doomed}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
        let after = app.get(uri).send().await.unwrap();
        assert_eq!(shape(&after.json()["data"]["items"]), "Cửa hàng,Giới thiệu");
        assert_ne!(after.header("etag"), etag);
        let stale = app.get(uri).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(stale.status_code(), StatusCode::OK);

        // Thiếu menu ở ngôn ngữ hỏi: rơi về ngôn ngữ mặc định (`vi`), `locale` trả ra là `vi`; chi tiết ở `locales.rs`.
        let other = app
            .get("/api/v1/menus/public/header?locale=en")
            .header("accept-language", "vi")
            .send()
            .await
            .unwrap();
        assert_eq!(other.status_code(), StatusCode::OK);
        assert_eq!(other.json()["data"]["locale"], "vi");
        // Không có vị trí đó ở cả hai ngôn ngữ: 404.
        let nowhere = app.get("/api/v1/menus/public/footer?locale=vi").send().await.unwrap();
        assert_eq!(nowhere.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(nowhere.json()["code"], "menus.public_menu_not_found");
    })
    .await
    .unwrap();
}

/// M2: chỉ bài đang đăng, cùng ngôn ngữ với menu, ra website; nhãn trống lấy tiêu đề; `href` ghép theo slug.
#[tokio::test]
async fn menu_cong_khai_chi_tro_toi_bai_dang_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let live = create_published_entry(&app, "Bài đang đăng").await;
        let draft = create_entry(&app, "Bài nháp bí mật").await;
        let english = publish_entry(&app, create_entry_in(&app, "English page", "en").await).await;
        let add = |v: String, body: Value| {
            let (app, menu) = (&app, &menu);
            async move { add_item(app, menu, &v, body).await }
        };
        // Nhãn bỏ trống: hợp lệ với mục bài; không hợp lệ với mục link.
        let a = add(v, json!({"entry_id": live})).await;
        assert_eq!(a.status_code(), StatusCode::CREATED, "{}", a.json());
        let v = a.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        let b = add(v.clone(), json!({"label": "", "url": "/x"})).await;
        assert_eq!(b.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let c = add(v, json!({"label": "Nháp", "entry_id": draft})).await;
        let v = c.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        let d = add(v, json!({"label": "Khác ngôn ngữ", "entry_id": english})).await;
        assert_eq!(d.status_code(), StatusCode::CREATED, "{}", d.json());

        let uri = "/api/v1/menus/public/header?locale=vi";
        let body = app.get(uri).send().await.unwrap();
        let data = body.json();
        let items = &data["data"]["items"];
        assert_eq!(shape(items), "Bài đang đăng");
        assert_eq!(items[0]["href"], "/bai-dang-dang");
        assert_eq!(items[0]["entry_id"], live);
        // Không lộ id bài nháp, nhãn hay tiêu đề của nó.
        let text = body.text();
        for secret in [draft.as_str(), "Nháp", "bí mật"] {
            assert!(!text.contains(secret), "thân công khai lộ `{secret}`: {text}");
        }
        // Quản trị vẫn thấy mục nháp.
        assert!(read_menu(&app, &menu).await["items"].to_string().contains(&draft));

        // Gỡ bài đang đăng thì mục biến mất; đăng lại thì quay về.
        let down = app
            .post(&format!("/api/v1/content/entries/{live}/unpublish"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(down.status_code(), StatusCode::OK, "{}", down.json());
        let hidden = app.get(uri).send().await.unwrap();
        assert_eq!(shape(&hidden.json()["data"]["items"]), "");
        publish_entry(&app, live.clone()).await;
        let back = app.get(uri).send().await.unwrap();
        assert_eq!(shape(&back.json()["data"]["items"]), "Bài đang đăng");
    })
    .await
    .unwrap();
}

/// Sửa nhãn rỗng: chỉ mục bài được; đổi bài sang link / nhóm mà không gửi nhãn cũng bị từ chối.
#[tokio::test]
async fn nhan_rong_khi_sua_chi_hop_le_voi_muc_bai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let entry = create_published_entry(&app, "Bài").await;
        let a = add_item(&app, &menu, &v, json!({"entry_id": entry})).await;
        let item = a.json()["data"]["id"].as_str().unwrap().to_owned();
        let link = add_url(&app, &menu, "*", "Link", None).await.0;
        let ok = patch_item(&app, &menu, &item, json!({"label": ""})).await;
        assert_eq!(ok.status_code(), StatusCode::OK, "{}", ok.json());
        for body in [json!({"label": ""}), json!({"label": "", "url": "/x"})] {
            let bad = patch_item(&app, &menu, &link, body).await;
            assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        }
        for body in [json!({"url": "/x"}), json!({"heading": true})] {
            let bad = patch_item(&app, &menu, &item, body).await;
            assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", bad.json());
        }
        let titled = app.get("/api/v1/menus/public/header?locale=vi").send().await.unwrap();
        assert_eq!(titled.json()["data"]["items"][0]["label"], "Bài");
    })
    .await
    .unwrap();
}

/// Mục trỏ tới BÀI VIẾT dẫn tới đúng địa chỉ của website (tiền tố bài viết của khách), là địa chỉ `content` tra ra được bài.
#[tokio::test]
async fn muc_tro_toi_bai_viet_dung_tien_to() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let new = json!({"kind": "post", "locale": "vi", "title": "Bài viết"});
        let made = app.post("/api/v1/content/entries").token("ada").json(new).send().await.unwrap();
        let id = made.json()["data"]["id"].as_str().unwrap().to_owned();
        let id = publish_entry(&app, id).await;
        let item = add_item(&app, &menu, &v, json!({"entry_id": id})).await;
        assert_eq!(item.status_code(), StatusCode::CREATED, "{}", item.json());
        let shown = app.get("/api/v1/menus/public/header?locale=vi").send().await.unwrap().json();
        let href = shown["data"]["items"][0]["href"].as_str().unwrap().to_owned();
        assert_eq!(href, "/bai-viet/bai-viet");
        let uri = format!("/api/v1/content/public/resolve?locale=vi&path={href}");
        let found = app.get(&uri).send().await.unwrap().json();
        assert_eq!(found["data"]["entry"]["id"], json!(id), "{found}");
    })
    .await
    .unwrap();
}
