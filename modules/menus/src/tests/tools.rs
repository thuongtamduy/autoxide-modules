//! Tool MCP ghi (cả menu và từng mục) — cùng service, permission, lỗi như REST.

use super::*;

/// Gọi tool, trả (có lỗi không, thân có cấu trúc).
async fn call(client: &autoxide_testkit::mcp::McpClient, name: &str, args: Value) -> (bool, Value) {
    let answer = client.call_tool(tool(name, args)).await.unwrap();
    (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
}

async fn tool_names(client: &autoxide_testkit::mcp::McpClient) -> Vec<String> {
    let tools = client.list_all_tools().await.unwrap();
    tools.iter().map(|t| t.name.to_string()).filter(|n| n.starts_with("menus.")).collect()
}

/// Thiếu quyền thì tool không hiện; gọi thẳng cũng bị chặn, không ghi được gì.
#[tokio::test]
async fn tool_ghi_thieu_quyen_bi_chan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let bob = app.mcp("bob").await.unwrap();
        let cam = app.mcp("cam").await.unwrap();
        let ada = app.mcp("ada").await.unwrap();

        let names = tool_names(&bob).await;
        assert!(
            !names
                .iter()
                .any(|n| n.contains("create") || n.contains("replace") || n.contains("delete"))
        );
        let names = tool_names(&cam).await;
        assert!(names.contains(&"menus.create_menu".to_owned()));
        assert!(names.contains(&"menus.replace_menu_items".to_owned()));
        assert!(!names.contains(&"menus.delete_menu".to_owned()));
        assert!(tool_names(&ada).await.contains(&"menus.delete_menu".to_owned()));

        let new = json!({"name": "X", "location": "footer", "locale": "vi"});
        let denied = bob.call_tool(tool("menus.create_menu", new)).await;
        assert!(denied.map(|a| a.is_error == Some(true)).unwrap_or(true));
        let denied =
            cam.call_tool(tool("menus.delete_menu", json!({"id": menu, "version": "*"}))).await;
        assert!(denied.map(|a| a.is_error == Some(true)).unwrap_or(true));
        let layout = json!({"id": menu, "version": "*", "items": []});
        let denied = bob.call_tool(tool("menus.replace_menu_items", layout)).await;
        assert!(denied.map(|a| a.is_error == Some(true)).unwrap_or(true));
        // Menu còn nguyên, cùng phiên bản, và bob không tạo được menu nào.
        let listed = app.get("/api/v1/menus").token("ada").send().await.unwrap().json();
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
        let still = read_menu(&app, &menu).await;
        assert_eq!(still["version"], v);
        for client in [bob, cam, ada] {
            client.cancel().await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Tạo qua tool; trùng vị trí + ngôn ngữ báo cùng mã như REST.
#[tokio::test]
async fn tool_tao_menu_cung_loi_voi_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let body = json!({"name": "Chân trang", "location": "footer", "locale": "vi"});
        let (error, made) = call(&ada, "menus.create_menu", body.clone()).await;
        assert!(!error, "{made}");
        let id = made["data"]["id"].as_str().unwrap();
        assert_eq!(read_menu(&app, id).await["name"], "Chân trang");
        let (error, dup) = call(&ada, "menus.create_menu", body.clone()).await;
        let (status, rest) = create_menu(&app, "ada", body).await;
        assert!(error);
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(dup["code"], rest["code"]);
        assert_eq!(dup["code"], "menus.menu_exists");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Sắp lại cây có `version`: đúng thì được, cũ thì bị từ chối như 412 của REST và không ghi gì.
#[tokio::test]
async fn tool_sap_lai_co_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v0) = header_menu(&app).await;
        let (a, v1) = add_url(&app, &menu, &v0, "A", None).await;
        let (b, v2) = add_url(&app, &menu, &v1, "B", None).await;
        let ada = app.mcp("ada").await.unwrap();
        let layout = json!([{"id": b, "children": [{"id": a}]}]);

        // Phiên bản cũ (v1): từ chối, cùng mã với REST.
        let stale = json!({"id": menu, "version": v1, "items": layout});
        let (error, problem) = call(&ada, "menus.replace_menu_items", stale).await;
        assert!(error);
        assert_eq!(problem["code"], "precondition_failed");
        let rest = app
            .put(&format!("/api/v1/menus/{menu}/layout"))
            .token("ada")
            .header("if-match", &etag(&v1))
            .json(json!({"items": layout}))
            .send()
            .await
            .unwrap();
        assert_eq!(rest.status_code(), StatusCode::PRECONDITION_FAILED);
        assert_eq!(shape(&read_menu(&app, &menu).await["items"]), "A,B");

        // Thiếu `version`: lỗi đầu vào, không ghi.
        let missing = ada
            .call_tool(tool("menus.replace_menu_items", json!({"id": menu, "items": layout})))
            .await;
        assert!(missing.map(|a| a.is_error == Some(true)).unwrap_or(true));
        assert_eq!(read_menu(&app, &menu).await["version"], v2, "thiếu version thì không ghi");

        // Cây sai dạng: lỗi kiểm đầu vào, không ghi.
        let (error, problem) = call(
            &ada,
            "menus.replace_menu_items",
            json!({"id": menu, "version": v2, "items": "x"}),
        )
        .await;
        assert!(error);
        assert_eq!(problem["code"], "validation_failed");

        // Đúng phiên bản: được, trả cây mới và phiên bản mới.
        let fresh = json!({"id": menu, "version": v2, "items": layout});
        let (error, ok) = call(&ada, "menus.replace_menu_items", fresh).await;
        assert!(!error, "{ok}");
        assert_eq!(shape(&ok["data"]["items"]), "B(A)");
        assert_ne!(ok["data"]["version"], v2.as_str());
        assert_eq!(shape(&read_menu(&app, &menu).await["items"]), "B(A)");

        // Hai lần ghi cùng phiên bản đồng thời: chỉ một thắng.
        let version = ok["data"]["version"].as_str().unwrap().to_owned();
        let up = json!({"id": menu, "version": version, "items": [{"id": a}, {"id": b}]});
        let down = json!({"id": menu, "version": version, "items": [{"id": b}, {"id": a}]});
        let ((e1, p1), (e2, p2)) = tokio::join!(
            call(&ada, "menus.replace_menu_items", up),
            call(&ada, "menus.replace_menu_items", down)
        );
        assert_ne!(e1, e2, "đúng một bên thắng");
        let loser = if e1 { &p1 } else { &p2 };
        assert_eq!(loser["code"], "precondition_failed");
        let last = shape(&read_menu(&app, &menu).await["items"]);
        assert_eq!(last, if e1 { "B,A" } else { "A,B" });

        // `version` dạng có ngoặc kép như `ETag`, và rác: rác bị 412, không ghi.
        let (error, junk) = call(
            &ada,
            "menus.replace_menu_items",
            json!({"id": menu, "version": "rác", "items": [{"id": a}, {"id": b}]}),
        )
        .await;
        assert!(error);
        assert_eq!(junk["code"], "precondition_failed");
        let (error, _) = call(
            &ada,
            "menus.replace_menu_items",
            json!({"id": menu, "version": "*", "items": [{"id": a}, {"id": b}]}),
        )
        .await;
        assert!(!error, "`*` bỏ qua kiểm phiên bản");
        // Cây sai luật (id lặp, id lạ): cùng lỗi như REST, không ghi.
        for items in
            [json!([{"id": a}, {"id": a}, {"id": b}]), json!([{"id": a}, {"id": Uuid::now_v7()}])]
        {
            let (error, bad) = call(
                &ada,
                "menus.replace_menu_items",
                json!({"id": menu, "version": "*", "items": items}),
            )
            .await;
            assert!(error, "{bad}");
            assert_eq!(bad["code"], "validation_failed");
        }
        assert_eq!(shape(&read_menu(&app, &menu).await["items"]), "A,B");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Xoá có `version`: cũ thì từ chối, đúng thì xoá (cả mục).
#[tokio::test]
async fn tool_xoa_menu_co_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v0) = header_menu(&app).await;
        let (_, v1) = add_url(&app, &menu, &v0, "A", None).await;
        let ada = app.mcp("ada").await.unwrap();
        let (error, problem) =
            call(&ada, "menus.delete_menu", json!({"id": menu, "version": v0})).await;
        assert!(error);
        assert_eq!(problem["code"], "precondition_failed");
        let (error, done) =
            call(&ada, "menus.delete_menu", json!({"id": menu, "version": v1})).await;
        assert!(!error, "{done}");
        let gone = app.get(&format!("/api/v1/menus/{menu}")).token("ada").send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::NOT_FOUND);
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Khách này không sắp lại, không xoá menu của khách kia qua tool.
#[tokio::test]
async fn tool_ghi_cach_ly_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &EDITOR)
            .user_in("own", "token-own", ADA, &EDITOR)
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, created) = create_menu(
            &app,
            "token-shared",
            json!({"name": "Riêng", "location": "header", "locale": "vi"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap();
        let other = app.mcp("token-own").await.unwrap();
        let (error, problem) =
            call(&other, "menus.delete_menu", json!({"id": id, "version": "*"})).await;
        assert!(error);
        assert_eq!(problem["code"], "menus.menu_not_found");
        let (error, problem) = call(
            &other,
            "menus.replace_menu_items",
            json!({"id": id, "version": "*", "items": []}),
        )
        .await;
        assert!(error);
        assert_eq!(problem["code"], "menus.menu_not_found");
        assert_eq!(read_menu_as(&app, "token-shared", id).await["name"], "Riêng");
        other.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Thêm / sửa / xoá một mục qua tool: cùng kiểm dữ liệu, cùng phiên bản như REST; mỗi lần ghi đổi phiên bản menu.
#[tokio::test]
async fn tool_them_sua_xoa_muc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v0) = header_menu(&app).await;
        let ada = app.mcp("ada").await.unwrap();

        let (error, added) = call(
            &ada,
            "menus.add_menu_item",
            json!({"id": menu, "version": v0, "label": "A", "url": "/a",
                   "badge": {"text": "Mới", "tone": "new"}, "feature": {"title": "Ô", "url": "/o"}}),
        )
        .await;
        assert!(!error, "{added}");
        let a = added["data"]["id"].as_str().unwrap().to_owned();
        let v1 = added["data"]["menu_version"].as_str().unwrap().to_owned();
        assert_eq!(added["data"]["badge"]["text"], "Mới");
        assert_eq!(added["data"]["feature"]["url"], "/o");

        // Phiên bản cũ: 412 như REST, không ghi.
        let stale = json!({"id": menu, "version": v0, "label": "B", "url": "/b"});
        let (error, problem) = call(&ada, "menus.add_menu_item", stale).await;
        assert!(error);
        assert_eq!(problem["code"], "precondition_failed");
        // Thiếu hay rỗng `version`: không ghi.
        let missing = ada
            .call_tool(tool("menus.add_menu_item", json!({"id": menu, "label": "B", "url": "/b"})))
            .await;
        assert!(missing.map(|r| r.is_error == Some(true)).unwrap_or(true));
        let (error, _) = call(
            &ada,
            "menus.delete_menu_item",
            json!({"id": menu, "item_id": a, "version": ""}),
        )
        .await;
        assert!(error);
        assert_eq!(shape(&read_menu(&app, &menu).await["items"]), "A");

        // Link bị chặn, ký tự đổi chiều chữ, badge / ô sai dạng: lỗi kiểm dữ liệu, không ghi.
        for (extra, field) in [
            (json!({"label": "x", "url": "javascript:alert(1)"}), "url"),
            (json!({"label": "gpj.\u{202e}elbat", "url": "/x"}), "label"),
            (json!({"label": "x\u{2066}", "url": "/x"}), "label"),
            (json!({"label": "x\u{200b}y", "url": "/x"}), "label"),
            (json!({"label": "x", "badge": {"text": "a\u{feff}b", "tone": "new"}}), "badge.text"),
            (json!({"label": "x", "badge": {"text": "a", "tone": "new", "la": 1}}), "badge"),
            (json!({"label": "x", "feature": "Ô"}), "feature"),
        ] {
            let mut body = json!({"id": menu, "version": v1});
            body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let (error, problem) = call(&ada, "menus.add_menu_item", body).await;
            assert!(error, "{extra}");
            assert_eq!(problem["code"], "validation_failed", "{extra}: {problem}");
            let fields = problem_fields(&problem);
            assert!(fields.iter().any(|(f, _)| f == field), "{extra}: {problem}");
        }
        assert_eq!(read_menu(&app, &menu).await["version"], v1);

        // Sửa: chỉ trường gửi đổi; `remove_badge` xoá badge.
        let (error, changed) = call(
            &ada,
            "menus.update_menu_item",
            json!({"id": menu, "item_id": a, "version": v1, "label": "A2", "remove_badge": true}),
        )
        .await;
        assert!(!error, "{changed}");
        assert_eq!(changed["data"]["label"], "A2");
        assert_eq!(changed["data"]["url"], "/a");
        assert_eq!(changed["data"]["badge"], Value::Null);
        assert_eq!(changed["data"]["feature"]["title"], "Ô");
        let v2 = changed["data"]["menu_version"].as_str().unwrap().to_owned();
        assert_ne!(v1, v2);
        let stale = json!({"id": menu, "item_id": a, "version": v1, "label": "Đè"});
        let (error, problem) = call(&ada, "menus.update_menu_item", stale).await;
        assert!(error);
        assert_eq!(problem["code"], "precondition_failed");

        // Mục con, rồi xoá mục cha: mất cả con.
        let (error, child) = call(
            &ada,
            "menus.add_menu_item",
            json!({"id": menu, "version": v2, "parent_id": a, "label": "Con", "url": "/c"}),
        )
        .await;
        assert!(!error, "{child}");
        let v3 = child["data"]["menu_version"].as_str().unwrap().to_owned();
        let stale = json!({"id": menu, "item_id": a, "version": v2});
        let (error, problem) = call(&ada, "menus.delete_menu_item", stale).await;
        assert!(error);
        assert_eq!(problem["code"], "precondition_failed");
        assert_eq!(shape(&read_menu(&app, &menu).await["items"]), "A2(Con)");
        let (error, left) = call(
            &ada,
            "menus.delete_menu_item",
            json!({"id": menu, "item_id": a, "version": v3}),
        )
        .await;
        assert!(!error, "{left}");
        assert_eq!(left["data"]["items"], json!([]));
        let (error, problem) = call(
            &ada,
            "menus.delete_menu_item",
            json!({"id": menu, "item_id": a, "version": "*"}),
        )
        .await;
        assert!(error);
        assert_eq!(problem["code"], "menus.item_not_found");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Tool mục menu cần `menus.write`: người chỉ đọc không thấy tool và gọi thẳng cũng không ghi được; khách khác không
/// chạm được menu này.
#[tokio::test]
async fn tool_muc_menu_quyen_va_cach_ly() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "writer", ADA, &EDITOR)
            .user_in("shared", "reader", BOB, &["menus.read"])
            .user_in("own", "other", ADA, &EDITOR)
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, created) = create_menu(
            &app,
            "writer",
            json!({"name": "Riêng", "location": "header", "locale": "vi"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let menu = created["data"]["id"].as_str().unwrap().to_owned();
        let writer = app.mcp("writer").await.unwrap();
        let (error, added) = call(
            &writer,
            "menus.add_menu_item",
            json!({"id": menu, "version": "*", "label": "A", "url": "/a"}),
        )
        .await;
        assert!(!error, "{added}");
        let item = added["data"]["id"].as_str().unwrap().to_owned();
        let calls = [
            ("menus.add_menu_item", json!({"id": menu, "version": "*", "label": "B", "url": "/b"})),
            (
                "menus.update_menu_item",
                json!({"id": menu, "item_id": item, "version": "*", "label": "B"}),
            ),
            ("menus.delete_menu_item", json!({"id": menu, "item_id": item, "version": "*"})),
        ];

        let reader = app.mcp("reader").await.unwrap();
        let names = tool_names(&reader).await;
        for (name, args) in &calls {
            assert!(!names.contains(&(*name).to_owned()), "{name}");
            let denied = reader.call_tool(tool(name, args.clone())).await;
            assert!(denied.map(|r| r.is_error == Some(true)).unwrap_or(true), "{name}");
        }
        let other = app.mcp("other").await.unwrap();
        for (name, args) in &calls {
            let (error, problem) = call(&other, name, args.clone()).await;
            assert!(error, "{name}");
            assert_eq!(problem["code"], "menus.menu_not_found", "{name}");
        }
        let found = read_menu_as(&app, "writer", &menu).await;
        assert_eq!(shape(&found["items"]), "A");
        for client in [writer, reader, other] {
            client.cancel().await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Đổi tên, đổi vị trí menu: cùng kết quả, cùng lỗi với `PATCH /menus/{id}`; mục giữ nguyên.
#[tokio::test]
async fn tool_doi_ten_va_vi_tri_menu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, version) = header_menu(&app).await;
        let before = read_menu(&app, &menu).await;
        let ada = app.mcp("ada").await.unwrap();
        let input =
            json!({"id": menu, "version": version, "name": "Đầu trang mới", "location": "top"});
        let (error, changed) = call(&ada, "menus.update_menu", input.clone()).await;
        assert!(!error, "{changed}");
        let after = read_menu(&app, &menu).await;
        assert_eq!((&after["name"], &after["location"]), (&json!("Đầu trang mới"), &json!("top")));
        assert_eq!(after["items"], before["items"]);
        assert_eq!(after["version"], changed["data"]["version"]);
        let (error, stale) = call(&ada, "menus.update_menu", input).await;
        assert!(error);
        assert_eq!(stale["code"], "precondition_failed");
        // Người chỉ đọc không thấy tool này.
        let bob = app.mcp("bob").await.unwrap();
        assert!(!tool_names(&bob).await.contains(&"menus.update_menu".to_owned()));
        for client in [ada, bob] {
            client.cancel().await.unwrap();
        }
    })
    .await
    .unwrap();
}
