//! Test của module `menus`: nhóm `items`; hàm giúp ở `mod.rs`.

use super::*;

#[tokio::test]
async fn them_muc_thanh_cay_dung_thu_tu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let (home, v) = add_url(&app, &menu, &v, "Trang chủ", None).await;
        let (shop, v) = add_url(&app, &menu, &v, "Cửa hàng", None).await;
        let (_, v) = add_url(&app, &menu, &v, "Áo", Some(&shop)).await;
        let (_, v) = add_url(&app, &menu, &v, "Quần", Some(&shop)).await;
        // Chèn vào đầu: các mục cùng cha được đánh số lại liên tục.
        let first = add_item(
            &app,
            &menu,
            &v,
            json!({"label": "Khuyến mại", "url": "/khuyen-mai", "position": 0}),
        )
        .await;
        assert_eq!(first.status_code(), StatusCode::CREATED, "{}", first.json());
        assert_eq!(first.json()["data"]["position"], 0);
        let _ = home;

        let tree = read_menu(&app, &menu).await;
        assert_eq!(shape(&tree["items"]), "Khuyến mại,Trang chủ,Cửa hàng(Áo,Quần)");
        let positions: Vec<i64> = tree["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["position"].as_i64().unwrap())
            .collect();
        assert_eq!(positions, [0, 1, 2]);

        // Sửa nhãn và đích; đích mới thay hẳn đích cũ.
        let version = first.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        let item = first.json()["data"]["id"].as_str().unwrap().to_owned();
        let edited = app
            .patch(&format!("/api/v1/menus/{menu}/items/{item}"))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"label": "Sale", "url": "https://example.com/sale"}))
            .send()
            .await
            .unwrap();
        assert_eq!(edited.status_code(), StatusCode::OK, "{}", edited.json());
        assert_eq!(edited.json()["data"]["label"], "Sale");
        assert_eq!(edited.json()["data"]["url"], "https://example.com/sale");
        assert_eq!(edited.json()["data"]["entry_id"], Value::Null);
        assert_ne!(edited.json()["data"]["menu_version"], version);

        // Mục không thuộc menu / không có: 404.
        let missing = app
            .patch(&format!("/api/v1/menus/{menu}/items/{}", Uuid::now_v7()))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"label": "Không có"}))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(missing.json()["code"], "menus.item_not_found");
    })
    .await
    .unwrap();
}

/// Link người dùng nhập được in ra website cho mọi khách: mọi dạng nguy hiểm bị chặn ở cả tạo lẫn sửa, và không
/// một dòng nào được lưu.
#[tokio::test]
async fn link_nguy_hiem_bi_chan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let bad = [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            " javascript:alert(1)",
            "java\tscript:alert(1)",
            "data:text/html;base64,PHNjcmlwdD4=",
            "vbscript:msgbox(1)",
            "//evil.example.com/x",
            "/\\evil.example.com",
            "https://user@example.com",
            "https://example.com/\"onclick=\"x",
            "mailto:a@example.com?subject=x&bcc=evil@example.com",
            "mailto:a@example.com%0d%0aBcc:evil@example.com",
            "mailto:a@example.com\nBcc:evil@example.com",
            "tel:+84 281 234 567;ext=1",
            "tel:*21#",
            "file:///etc/passwd",
            "example.com",
        ];
        for url in bad {
            let answer = add_item(&app, &menu, &v, json!({"label": "Xấu", "url": url})).await;
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{url:?}");
            assert_eq!(
                problem_fields(&answer.json()),
                [("url".to_owned(), "link".to_owned())],
                "{url:?}"
            );
        }
        // Cả hai đích cùng lúc.
        let both = add_item(
            &app,
            &menu,
            &v,
            json!({"label": "x", "url": "/a", "entry_id": Uuid::now_v7()}),
        )
        .await;
        assert_eq!(problem_fields(&both.json()), [("url".to_owned(), "exclusive".to_owned())]);
        // Nhãn có ký tự điều khiển.
        let control = add_item(&app, &menu, &v, json!({"label": "a\u{7}b", "url": "/a"})).await;
        assert_eq!(problem_fields(&control.json()), [("label".to_owned(), "length".to_owned())]);

        // Sửa một mục đang tốt thành link xấu: bị chặn, mục giữ nguyên.
        let (item, _) = add_url(&app, &menu, &v, "Tốt", None).await;
        let patch = app
            .patch(&format!("/api/v1/menus/{menu}/items/{item}"))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"url": "javascript:alert(document.cookie)"}))
            .send()
            .await
            .unwrap();
        assert_eq!(patch.status_code(), StatusCode::UNPROCESSABLE_ENTITY);

        let tree = read_menu(&app, &menu).await;
        assert_eq!(shape(&tree["items"]), "Tốt");
        assert_eq!(tree["items"][0]["url"], "https://example.com/x");

        // Link đúng thì qua, kể cả dạng đường dẫn và có dấu tiếng Việt trong query.
        for ok in ["https://example.com/a?b=Đà%20Lạt#c", "HTTP://example.com", "/gioi-thieu"] {
            let answer = add_item(&app, &menu, "*", json!({"label": "Tốt", "url": ok})).await;
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{ok}: {}", answer.json());
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn muc_tro_toi_bai_viet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        // Bài không có: 422 ở `entry_id`; id của khách khác cũng như không có.
        let missing =
            add_item(&app, &menu, &v, json!({"label": "Ma", "entry_id": Uuid::now_v7()})).await;
        assert_eq!(missing.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            problem_fields(&missing.json()),
            [("entry_id".to_owned(), "not_found".to_owned())]
        );

        let entry = create_entry(&app, "Giới thiệu").await;
        let ok = add_item(&app, &menu, &v, json!({"label": "Giới thiệu", "entry_id": entry})).await;
        assert_eq!(ok.status_code(), StatusCode::CREATED, "{}", ok.json());
        assert_eq!(ok.json()["data"]["entry_id"], entry);
        assert_eq!(ok.json()["data"]["url"], Value::Null);
        // Đổi sang bài không có: bị chặn.
        let item = ok.json()["data"]["id"].as_str().unwrap().to_owned();
        let bad = app
            .patch(&format!("/api/v1/menus/{menu}/items/{item}"))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"entry_id": Uuid::now_v7()}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chuyen_muc_chan_vong_va_qua_sau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let (a, v) = add_url(&app, &menu, &v, "a", None).await;
        let (b, v) = add_url(&app, &menu, &v, "b", Some(&a)).await;
        let (c, v) = add_url(&app, &menu, &v, "c", Some(&b)).await;
        let (d, v) = add_url(&app, &menu, &v, "d", Some(&c)).await;
        let (e, _) = add_url(&app, &menu, &v, "e", None).await;
        let mv = |item: &str, body: Value| {
            let uri = format!("/api/v1/menus/{menu}/items/{item}/move");
            let app = &app;
            async move {
                app.post(&uri).token("ada").header("if-match", "*").json(body).send().await.unwrap()
            }
        };
        // Quá 4 cấp: thêm con của `d` (cấp 5); chuyển cả cây a-b-c-d xuống dưới `e`.
        let deep =
            add_item(&app, &menu, "*", json!({"label": "x", "url": "/x", "parent_id": d})).await;
        assert_eq!(deep.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem_fields(&deep.json()), [("parent_id".to_owned(), "depth".to_owned())]);
        let deep_move = mv(&a, json!({"parent_id": e})).await;
        assert_eq!(
            problem_fields(&deep_move.json()),
            [("parent_id".to_owned(), "depth".to_owned())]
        );

        // Vòng: vào chính nó, vào con cháu của nó.
        for target in [&a, &b, &d] {
            let looped = mv(&a, json!({"parent_id": target})).await;
            assert_eq!(looped.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{target}");
            assert_eq!(
                problem_fields(&looped.json()),
                [("parent_id".to_owned(), "cycle".to_owned())]
            );
        }
        // Cha không thuộc menu / mục không có.
        let nowhere = mv(&a, json!({"parent_id": Uuid::now_v7()})).await;
        assert_eq!(
            problem_fields(&nowhere.json()),
            [("parent_id".to_owned(), "not_found".to_owned())]
        );
        assert_eq!(
            mv(&Uuid::now_v7().to_string(), json!({})).await.status_code(),
            StatusCode::NOT_FOUND
        );

        // Bị từ chối thì cây không đổi.
        assert_eq!(shape(&read_menu(&app, &menu).await["items"]), "a(b(c(d))),e");

        // Chuyển đúng: `c` (kèm `d`) lên gốc, đứng đầu; rồi `e` vào dưới `a`.
        let moved = mv(&c, json!({"parent_id": null, "position": 0})).await;
        assert_eq!(moved.status_code(), StatusCode::OK, "{}", moved.json());
        assert_eq!(shape(&moved.json()["data"]["items"]), "c(d),a(b),e");
        let moved = mv(&e, json!({"parent_id": a})).await;
        assert_eq!(shape(&moved.json()["data"]["items"]), "c(d),a(b,e)");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sap_lai_ca_cay_va_xoa_muc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let (a, v) = add_url(&app, &menu, &v, "a", None).await;
        let (b, v) = add_url(&app, &menu, &v, "b", None).await;
        let (c, v) = add_url(&app, &menu, &v, "c", Some(&a)).await;
        let layout = |items: Value| {
            let uri = format!("/api/v1/menus/{menu}/layout");
            let app = &app;
            async move {
                app.put(&uri)
                    .token("ada")
                    .header("if-match", "*")
                    .json(json!({ "items": items }))
                    .send()
                    .await
                    .unwrap()
            }
        };
        let ok = layout(json!([{"id": b, "children": [{"id": c}]}, {"id": a}])).await;
        assert_eq!(ok.status_code(), StatusCode::OK, "{}", ok.json());
        assert_eq!(shape(&ok.json()["data"]["items"]), "b(c),a");
        let _ = v;

        // Thiếu mục, mục lặp, mục lạ, quá sâu: 422, cây không đổi.
        for (items, code) in [
            (json!([{"id": a}, {"id": b}]), "missing"),
            (json!([{"id": a, "children": [{"id": a}]}, {"id": b}, {"id": c}]), "duplicate"),
            (json!([{"id": a}, {"id": b}, {"id": c}, {"id": Uuid::now_v7()}]), "unknown"),
        ] {
            let bad = layout(items).await;
            assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(problem_fields(&bad.json()), [("items".to_owned(), code.to_owned())]);
        }
        assert_eq!(shape(&read_menu(&app, &menu).await["items"]), "b(c),a");

        // Xoá mục cha: xoá cả mục con, các mục còn lại đánh số lại liên tục.
        let removed = app
            .delete(&format!("/api/v1/menus/{menu}/items/{b}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status_code(), StatusCode::OK, "{}", removed.json());
        assert_eq!(shape(&removed.json()["data"]["items"]), "a");
        assert_eq!(removed.json()["data"]["items"][0]["position"], 0);
        let gone = app
            .delete(&format!("/api/v1/menus/{menu}/items/{c}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(gone.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}
