//! Test của module `menus`: nhóm `look` — mục nhóm (tiêu đề), `mailto:` / `tel:`, icon, highlight, badge.

use super::*;

const PUBLIC: &str = "/api/v1/menus/public/header?locale=vi";

async fn patch_item(app: &TestApp, menu: &str, item: &str, body: Value) -> TestResponse {
    app.patch(&format!("/api/v1/menus/{menu}/items/{item}"))
        .token("ada")
        .header("if-match", "*")
        .json(body)
        .send()
        .await
        .unwrap()
}

async fn public_items(app: &TestApp) -> Value {
    let answer = app.get(PUBLIC).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    answer.json()["data"]["items"].clone()
}

#[tokio::test]
async fn muc_nhom_chi_hien_khi_con_con() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        // Không `url`, không `entry_id`: mục nhóm.
        let group = add_item(&app, &menu, &v, json!({"label": "Hỗ trợ"})).await;
        assert_eq!(group.status_code(), StatusCode::CREATED, "{}", group.json());
        assert_eq!(group.json()["data"]["heading"], true);
        assert_eq!(group.json()["data"]["url"], Value::Null);
        let group_id = group.json()["data"]["id"].as_str().unwrap().to_owned();
        let v = group.json()["data"]["menu_version"].as_str().unwrap().to_owned();

        // Chưa có con: ẩn ở endpoint công khai, vẫn thấy ở quản trị.
        assert_eq!(shape(&public_items(&app).await), "");
        assert_eq!(shape(&read_menu(&app, &menu).await["items"]), "Hỗ trợ");

        // Con là bài đã xoá: nhóm cũng mất (tính sau khi bỏ con).
        let doomed = create_published_entry(&app, "Sắp xoá").await;
        let child = add_item(
            &app,
            &menu,
            &v,
            json!({"label": "Bài", "entry_id": doomed, "parent_id": group_id}),
        )
        .await;
        assert_eq!(child.status_code(), StatusCode::CREATED, "{}", child.json());
        let v = child.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        assert_eq!(shape(&public_items(&app).await), "Hỗ trợ(Bài)");
        let removed = app
            .delete(&format!("/api/v1/content/entries/{doomed}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(shape(&public_items(&app).await), "");

        // Nhóm lồng nhóm: chỉ hiện khi có một mục thật ở dưới.
        let inner =
            add_item(&app, &menu, &v, json!({"label": "Nhóm con", "parent_id": group_id})).await;
        let inner_id = inner.json()["data"]["id"].as_str().unwrap().to_owned();
        let v = inner.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        assert_eq!(shape(&public_items(&app).await), "");
        let (_, _) = add_url(&app, &menu, &v, "Liên hệ", Some(&inner_id)).await;
        assert_eq!(shape(&public_items(&app).await), "Hỗ trợ(Nhóm con(Liên hệ))");

        // Đổi mục có đích thành nhóm: bỏ đích cũ; không đi cùng `url`.
        let (link, _) = add_url(&app, &menu, "*", "Cũ", None).await;
        let both = patch_item(&app, &menu, &link, json!({"heading": true, "url": "/a"})).await;
        assert_eq!(problem_fields(&both.json()), [("heading".to_owned(), "exclusive".to_owned())]);
        let turned = patch_item(&app, &menu, &link, json!({"heading": true})).await;
        assert_eq!(turned.status_code(), StatusCode::OK, "{}", turned.json());
        assert_eq!(turned.json()["data"]["heading"], true);
        assert_eq!(turned.json()["data"]["url"], Value::Null);
        // Và ngược lại: gán đích cho nhóm thì hết là nhóm.
        let back = patch_item(&app, &menu, &link, json!({"url": "/lai"})).await;
        assert_eq!(back.json()["data"]["heading"], false);
        assert_eq!(back.json()["data"]["url"], "/lai");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mailto_tel_dung_va_chan_chen_ky_tu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let mut v = v;
        for ok in ["mailto:lien-he@example.com", "tel:+842812345678", "TEL:028-1234-5678"] {
            let answer = add_item(&app, &menu, &v, json!({"label": "Liên hệ", "url": ok})).await;
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{ok}: {}", answer.json());
            v = answer.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        }
        for bad in [
            "mailto:a@example.com?cc=evil@example.com",
            "mailto:a@example.com,evil@example.com",
            "mailto:a%0d%0aBcc:x@example.com",
            "mailto:a@example.com\r\nBcc: x@example.com",
            "mailto:a\u{0}@example.com",
            "mailto:a\u{2028}b@example.com",
            "tel:+84\u{0}2812345678",
            "tel:028 1234 5678",
            "tel:028\n1234567",
        ] {
            let answer = add_item(&app, &menu, &v, json!({"label": "Xấu", "url": bad})).await;
            // NUL bị kernel từ chối ngay ở lớp JSON (400); còn lại là lỗi `link` của module (422).
            if bad.contains('\u{0}') {
                assert_eq!(answer.status_code(), StatusCode::BAD_REQUEST, "{bad:?}");
                continue;
            }
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
            assert_eq!(problem_fields(&answer.json()), [("url".to_owned(), "link".to_owned())]);
        }
        // Ra endpoint công khai đúng nguyên văn.
        let items = public_items(&app).await;
        let hrefs: Vec<&str> =
            items.as_array().unwrap().iter().map(|item| item["href"].as_str().unwrap()).collect();
        assert_eq!(hrefs, ["mailto:lien-he@example.com", "tel:+842812345678", "TEL:028-1234-5678"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn icon_highlight_theo_danh_sach_co_dinh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let made = add_item(
            &app,
            &menu,
            &v,
            json!({"label": "Khuyến mại", "url": "/sale", "icon": "percent", "highlight": "sale"}),
        )
        .await;
        assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.json());
        assert_eq!(made.json()["data"]["icon"], "percent");
        assert_eq!(made.json()["data"]["highlight"], "sale");
        let id = made.json()["data"]["id"].as_str().unwrap().to_owned();

        // Giá trị ngoài danh sách: chặn, báo cả hai lỗi một lần, mục giữ nguyên.
        let bad =
            patch_item(&app, &menu, &id, json!({"icon": "<script>", "highlight": "red"})).await;
        assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            problem_fields(&bad.json()),
            [
                ("icon".to_owned(), "choice".to_owned()),
                ("highlight".to_owned(), "choice".to_owned())
            ]
        );
        let tree = read_menu(&app, &menu).await;
        assert_eq!(tree["items"][0]["icon"], "percent");

        let public = public_items(&app).await;
        assert_eq!(public[0]["icon"], "percent");
        assert_eq!(public[0]["highlight"], "sale");

        // Chuỗi rỗng là xoá; không gửi là giữ.
        let kept = patch_item(&app, &menu, &id, json!({"label": "Sale"})).await;
        assert_eq!(kept.json()["data"]["icon"], "percent");
        let cleared = patch_item(&app, &menu, &id, json!({"icon": "", "highlight": ""})).await;
        assert_eq!(cleared.json()["data"]["icon"], Value::Null);
        assert_eq!(cleared.json()["data"]["highlight"], Value::Null);

        // Mục không gửi gì cũng tạo được: không icon, không highlight.
        let plain = add_item(&app, &menu, "*", json!({"label": "Trơn", "url": "/x"})).await;
        assert_eq!(plain.json()["data"]["icon"], Value::Null);
        assert_eq!(plain.json()["data"]["badge"], Value::Null);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn badge_co_han_bat_tat_tinh_o_endpoint_cong_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let past = "2020-01-01T00:00:00Z";
        let future = "2999-01-01T00:00:00Z";
        let mut id_of = std::collections::HashMap::new();
        let mut v = v;
        for (label, badge) in [
            ("Đang chạy", json!({"text": "-50%", "tone": "sale", "from": past, "until": future})),
            ("Chưa tới", json!({"text": "Mới", "tone": "new", "from": future})),
            ("Hết hạn", json!({"text": "Cũ", "tone": "neutral", "until": past})),
            ("Không hạn", json!({"text": "Hot", "tone": "brand"})),
        ] {
            let answer =
                add_item(&app, &menu, &v, json!({"label": label, "url": "/x", "badge": badge}))
                    .await;
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{label}: {}", answer.json());
            v = answer.json()["data"]["menu_version"].as_str().unwrap().to_owned();
            id_of.insert(label, answer.json()["data"]["id"].as_str().unwrap().to_owned());
        }
        // Mọi mục vẫn hiện; chỉ badge đang trong hạn được trả.
        let public = public_items(&app).await;
        assert_eq!(shape(&public), "Đang chạy,Chưa tới,Hết hạn,Không hạn");
        assert_eq!(public[0]["badge"], json!({"text": "-50%", "tone": "sale"}));
        assert_eq!(public[1]["badge"], Value::Null);
        assert_eq!(public[2]["badge"], Value::Null);
        assert_eq!(public[3]["badge"], json!({"text": "Hot", "tone": "brand"}));
        // Quản trị thấy đủ cả badge ngoài hạn, kèm hạn.
        let tree = read_menu(&app, &menu).await;
        assert_eq!(tree["items"][2]["badge"]["text"], "Cũ");
        assert_eq!(tree["items"][2]["badge"]["until"], past);

        // Hạn sai, tông / chữ sai: báo từng trường.
        let bad = add_item(
            &app,
            &menu,
            &v,
            json!({"label": "x", "url": "/x",
                   "badge": {"text": "", "tone": "red", "from": future, "until": past}}),
        )
        .await;
        assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            problem_fields(&bad.json()),
            [
                ("badge.text".to_owned(), "length".to_owned()),
                ("badge.tone".to_owned(), "choice".to_owned()),
                ("badge.until".to_owned(), "range".to_owned()),
            ]
        );
        let control = add_item(
            &app,
            &menu,
            &v,
            json!({"label": "x", "url": "/x", "badge": {"text": "a\u{7}", "tone": "sale"}}),
        )
        .await;
        assert_eq!(
            problem_fields(&control.json()),
            [("badge.text".to_owned(), "length".to_owned())]
        );

        // Gõ nhầm tên trường của badge: lỗi, không lặng lẽ lưu badge không hết hạn.
        let typo = add_item(
            &app,
            &menu,
            &v,
            json!({"label": "x", "url": "/x", "badge": {"text": "a", "tone": "sale", "untill": future}}),
        )
        .await;
        assert!(typo.status_code().is_client_error(), "{}", typo.json());

        // Đổi badge, rồi xoá; `badge` cùng `remove_badge` là lỗi.
        let running = &id_of["Đang chạy"];
        let swapped =
            patch_item(&app, &menu, running, json!({"badge": {"text": "Mới", "tone": "new"}}))
                .await;
        assert_eq!(swapped.json()["data"]["badge"]["text"], "Mới");
        assert_eq!(swapped.json()["data"]["badge"]["until"], Value::Null);
        let both = patch_item(
            &app,
            &menu,
            running,
            json!({"badge": {"text": "Mới", "tone": "new"}, "remove_badge": true}),
        )
        .await;
        assert_eq!(problem_fields(&both.json()), [("badge".to_owned(), "exclusive".to_owned())]);
        let removed = patch_item(&app, &menu, running, json!({"remove_badge": true})).await;
        assert_eq!(removed.json()["data"]["badge"], Value::Null);
        assert_eq!(public_items(&app).await[0]["badge"], Value::Null);
    })
    .await
    .unwrap();
}
