//! Test của module `menus`: nhóm `menus`; hàm giúp ở `mod.rs`.

use super::*;

#[tokio::test]
async fn tao_xem_sua_xoa_menu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (status, created) = create_menu(
            &app,
            "ada",
            json!({"name": "Menu chính", "location": "header", "locale": "vi"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["items"], json!([]));
        let id = created["data"]["id"].as_str().unwrap();
        let uri = format!("/api/v1/menus/{id}");

        // Xem: `ETag` là phiên bản, khớp `version` trong thân.
        let read = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(read.status_code(), StatusCode::OK);
        let etag = read.header("etag").to_owned();
        assert_eq!(etag, format!("\"{}\"", read.json()["data"]["version"].as_str().unwrap()));

        // Sửa thiếu `If-Match`: 428; đúng phiên bản: được; phiên bản cũ: 412.
        let change = json!({"name": "Menu đầu trang"});
        let missing = app.patch(&uri).token("ada").json(change.clone()).send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::PRECONDITION_REQUIRED);
        let updated = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(change)
            .send()
            .await
            .unwrap();
        assert_eq!(updated.status_code(), StatusCode::OK, "{}", updated.json());
        assert_eq!(updated.json()["data"]["name"], "Menu đầu trang");
        assert_eq!(updated.json()["data"]["location"], "header");
        let new_etag = updated.header("etag").to_owned();
        assert_ne!(new_etag, etag);
        let stale = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"name": "Ghi đè"}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED);
        let stale_delete =
            app.delete(&uri).token("ada").header("if-match", &etag).send().await.unwrap();
        assert_eq!(stale_delete.status_code(), StatusCode::PRECONDITION_FAILED);

        // Xoá đúng phiên bản, rồi không còn.
        let deleted =
            app.delete(&uri).token("ada").header("if-match", &new_etag).send().await.unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT);
        let gone = app.get(&uri).token("ada").header("accept-language", "vi").send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(gone.json()["code"], "menus.menu_not_found");
        assert_eq!(gone.json()["type"], format!("{}#menus.menu_not_found", crate::ERROR_DOCS));
        assert_eq!(gone.json()["detail"], format!("Không có menu `{id}`."));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_sach_menu_phan_trang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for location in ["header", "footer", "sidebar"] {
            let body = json!({"name": location, "location": location, "locale": "vi"});
            assert_eq!(create_menu(&app, "ada", body).await.0, StatusCode::CREATED);
        }
        // Mới nhất trước, hai menu một trang, theo `next_cursor` tới hết.
        let mut names = Vec::new();
        let mut uri = "/api/v1/menus?limit=2".to_owned();
        loop {
            let page = app.get(&uri).token("bob").send().await.unwrap();
            assert_eq!(page.status_code(), StatusCode::OK, "{}", page.json());
            let page = page.json();
            for menu in page["data"].as_array().unwrap() {
                assert!(menu.get("items").is_none(), "danh sách không kèm mục");
                names.push(menu["name"].as_str().unwrap().to_owned());
            }
            match page["pagination"]["next_cursor"].as_str() {
                Some(cursor) => uri = format!("/api/v1/menus?limit=2&cursor={cursor}"),
                None => break,
            }
        }
        assert_eq!(names, ["sidebar", "footer", "header"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn menu_trung_vi_tri_va_du_lieu_sai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        header_menu(&app).await;
        // Cùng vị trí và ngôn ngữ: 409; khác ngôn ngữ hay khác vị trí thì được.
        let again = json!({"name": "Khác tên", "location": "header", "locale": "vi"});
        let (status, problem) = create_menu(&app, "ada", again).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "menus.menu_exists");
        assert_eq!(
            problem["detail"],
            "Website này đã có menu cho vị trí `header` ở ngôn ngữ `vi`."
        );
        let english = json!({"name": "Main", "location": "header", "locale": "en"});
        assert_eq!(create_menu(&app, "ada", english).await.0, StatusCode::CREATED);
        let footer = json!({"name": "Footer", "location": "footer", "locale": "vi"});
        assert_eq!(create_menu(&app, "ada", footer).await.0, StatusCode::CREATED);

        // Mọi lỗi của dữ liệu vào báo cùng một lần.
        let bad = json!({"name": "  ", "location": "Header Menu", "locale": "Tiếng Việt"});
        let (status, problem) = create_menu(&app, "ada", bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let fields: Vec<_> = problem_fields(&problem).into_iter().map(|(field, _)| field).collect();
        assert_eq!(fields, ["name", "location", "locale"], "{problem}");

        // Đổi vị trí sang vị trí đã có: 409.
        let (_, version) = {
            let list = app.get("/api/v1/menus").token("ada").send().await.unwrap();
            let menu = list.json()["data"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["location"] == "footer")
                .cloned()
                .unwrap();
            (menu["id"].as_str().unwrap().to_owned(), menu["version"].as_str().unwrap().to_owned())
        };
        let list = app.get("/api/v1/menus").token("ada").send().await.unwrap();
        let footer_id = list.json()["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["location"] == "footer")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let clash = app
            .patch(&format!("/api/v1/menus/{footer_id}"))
            .token("ada")
            .header("if-match", &etag(&version))
            .json(json!({"location": "header"}))
            .send()
            .await
            .unwrap();
        assert_eq!(clash.status_code(), StatusCode::CONFLICT);
        assert_eq!(clash.json()["code"], "menus.menu_exists");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn kiem_quyen_tung_viec() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"name": "Menu", "location": "header", "locale": "vi"});
        // `bob` không có `menus.write`; không token: 401.
        let (status, problem) = create_menu(&app, "bob", body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(problem["code"], "permission_denied");
        assert_eq!(
            app.get("/api/v1/menus").send().await.unwrap().status_code(),
            StatusCode::UNAUTHORIZED
        );
        // `cam` viết được nhưng không xoá được.
        let (status, created) = create_menu(&app, "cam", body).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap();
        let uri = format!("/api/v1/menus/{id}");
        let refused = app.delete(&uri).token("cam").header("if-match", "*").send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
        // `bob` đọc được nhưng không sửa được menu hay mục.
        assert_eq!(app.get(&uri).token("bob").send().await.unwrap().status_code(), StatusCode::OK);
        let item = json!({"label": "x", "url": "/x"});
        let refused = app
            .post(&format!("{uri}/items"))
            .token("bob")
            .header("if-match", "*")
            .json(item.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
        let allowed = app
            .post(&format!("{uri}/items"))
            .token("cam")
            .header("if-match", "*")
            .json(item)
            .send()
            .await
            .unwrap();
        assert_eq!(allowed.status_code(), StatusCode::CREATED);
        let removed = app.delete(&uri).token("ada").header("if-match", "*").send().await.unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
    })
    .await
    .unwrap();
}

/// REST và MCP dùng chung service: ghi qua REST, đọc qua tool, cùng dạng.
#[tokio::test]
async fn tool_mcp_doc_cung_du_lieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        add_url(&app, &menu, &v, "Một", None).await;
        let bob = app.mcp("bob").await.unwrap();
        let listed = bob.call_tool(tool("menus.list_menus", json!({}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"][0]["id"], menu);
        assert!(listed["pagination"].is_object(), "{listed}");
        let one = bob.call_tool(tool("menus.get_menu", json!({"id": menu}))).await.unwrap();
        let one = one.structured_content.unwrap();
        assert_eq!(shape(&one["data"]["items"]), "Một", "{one}");
        bob.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Mỗi lần ghi thành công một event, trong bảng outbox của module (cùng transaction với thay đổi).
#[tokio::test]
async fn moi_lan_ghi_mot_event() {
    #[derive(autoxide_kernel::db::Record, Clone, Debug)]
    #[record(table = "menus_events", scope = tenant)]
    struct OutboxRow {
        #[record(primary_key)]
        id: Uuid,
        tenant_id: TenantKey,
        name: String,
        payload: String,
    }
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let (_, v) = add_url(&app, &menu, &v, "Một", None).await;
        // Đổi tên rồi xoá.
        let uri = format!("/api/v1/menus/{menu}");
        let renamed = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag(&v))
            .json(json!({"name": "Mới"}))
            .send()
            .await
            .unwrap();
        assert_eq!(renamed.status_code(), StatusCode::OK);
        let version = renamed.header("etag").to_owned();
        app.delete(&uri).token("ada").header("if-match", &version).send().await.unwrap();
        // Lệnh bị từ chối không để lại event.
        let rejected = add_item(&app, &menu, "*", json!({"label": "x", "url": "/x"})).await;
        assert_eq!(rejected.status_code(), StatusCode::NOT_FOUND);

        let rows = autoxide_testkit::all_tenants(app.database())
            .read()
            .find::<OutboxRow>()
            .order_asc(OutboxRow::ID)
            .all()
            .await
            .unwrap();
        // Đổi tên: `before` giữ tên cũ, `after` tên mới (audit cần cả hai).
        let renamed_event = rows.iter().rev().find(|row| row.name == "menus.menu_updated").unwrap();
        let change: Value = serde_json::from_str(&renamed_event.payload).unwrap();
        assert_eq!(change["before"]["name"], "Menu chính", "{change}");
        assert_eq!(change["after"]["name"], "Mới", "{change}");
        let names: Vec<_> = rows.into_iter().map(|row| row.name).collect();
        assert_eq!(
            names,
            [
                "menus.menu_created",
                "menus.menu_updated",
                "menus.menu_updated",
                "menus.menu_deleted"
            ]
        );
    })
    .await
    .unwrap();
}
