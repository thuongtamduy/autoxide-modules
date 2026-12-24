//! Test ô nổi bật (`feature`) và chặn ký tự định dạng / vô hình của Unicode trong chữ hiển thị.

use autoxide_kernel::time::Timestamp;

use super::*;
use crate::entity::Item;
use crate::public::{Live, publish};
use crate::service::Node;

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
async fn o_noi_bat_tao_sua_xoa_va_ra_endpoint_cong_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let file = Uuid::now_v7();
        let created = add_item(
            &app,
            &menu,
            &v,
            json!({
                "label": "Sản phẩm", "url": "/san-pham",
                "feature": {
                    "title": "Bộ sưu tập mới", "summary": "Giảm 30% tuần này",
                    "url": "/bo-suu-tap", "image_file_id": file
                }
            }),
        )
        .await;
        assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.json());
        let id = created.json()["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(created.json()["data"]["feature"]["title"], "Bộ sưu tập mới");
        // Mục không có ô: `null`.
        let (plain, _) = add_url(&app, &menu, "*", "Thường", None).await;

        // Quản trị thấy đủ trường; công khai đổi `url` thành `href`.
        let admin = read_menu(&app, &menu).await;
        assert_eq!(admin["items"][0]["feature"]["image_file_id"], file.to_string());
        assert_eq!(admin["items"][1]["feature"], Value::Null);
        let public = public_items(&app).await;
        assert_eq!(
            public[0]["feature"],
            json!({
                "title": "Bộ sưu tập mới", "summary": "Giảm 30% tuần này",
                "href": "/bo-suu-tap", "image_file_id": file.to_string(), "image_url": null, "image": null
            })
        );
        assert_eq!(public[1]["feature"], Value::Null);

        // Thay ô: thay hẳn (trường bỏ trống thì mất, không giữ giá trị cũ).
        let replaced =
            patch_item(&app, &menu, &id, json!({"feature": {"title": "Chỉ tiêu đề"}})).await;
        assert_eq!(replaced.status_code(), StatusCode::OK, "{}", replaced.json());
        assert_eq!(
            replaced.json()["data"]["feature"],
            json!({"title": "Chỉ tiêu đề", "summary": null, "url": null, "image_file_id": null})
        );
        // Sửa nhãn không đụng ô.
        let renamed = patch_item(&app, &menu, &id, json!({"label": "Hàng hoá"})).await;
        assert_eq!(renamed.json()["data"]["feature"]["title"], "Chỉ tiêu đề");
        // `feature` cùng `remove_feature` là lỗi; riêng `remove_feature` xoá.
        let both = patch_item(
            &app,
            &menu,
            &id,
            json!({"feature": {"title": "x"}, "remove_feature": true}),
        )
        .await;
        assert_eq!(problem_fields(&both.json()), [("feature".to_owned(), "exclusive".to_owned())]);
        let removed = patch_item(&app, &menu, &id, json!({"remove_feature": true})).await;
        assert_eq!(removed.json()["data"]["feature"], Value::Null);
        assert_eq!(public_items(&app).await[0]["feature"], Value::Null);
        // Mục khác không bị ảnh hưởng.
        assert_eq!(read_menu(&app, &menu).await["items"][1]["id"], plain);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn o_noi_bat_kiem_chat_bao_moi_loi_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let long = "x".repeat(301);
        let bad = add_item(
            &app,
            &menu,
            &v,
            json!({"label": "A", "url": "/a",
                   "feature": {"title": "", "summary": long, "url": "javascript:alert(1)"}}),
        )
        .await;
        assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            problem_fields(&bad.json()),
            [
                ("feature.title".to_owned(), "length".to_owned()),
                ("feature.summary".to_owned(), "length".to_owned()),
                ("feature.url".to_owned(), "link".to_owned()),
            ]
        );
        // Link kiểm bằng đúng bộ kiểm của mục: `//host`, `data:` đều bị chặn; `mailto:` / `tel:` đúng thì nhận.
        for url in ["//evil.example.com", "data:text/html,x", "https://u@example.com", "/a b"] {
            let answer = add_item(
                &app,
                &menu,
                "*",
                json!({"label": "A", "url": "/a", "feature": {"title": "T", "url": url}}),
            )
            .await;
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{url}");
        }
        for url in ["mailto:lien-he@example.com", "tel:+842812345678", "https://example.com/x"] {
            let answer = add_item(
                &app,
                &menu,
                "*",
                json!({"label": "A", "url": "/a", "feature": {"title": "T", "url": url}}),
            )
            .await;
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{url}");
        }
        // Gõ nhầm tên trường: lỗi, không lặng lẽ lưu.
        let typo = add_item(
            &app,
            &menu,
            "*",
            json!({"label": "A", "url": "/a", "feature": {"title": "T", "imge_file_id": null}}),
        )
        .await;
        assert!(typo.status_code().is_client_error(), "{}", typo.json());
    })
    .await
    .unwrap();
}

/// Ký tự đổi chiều chữ / vô hình bị từ chối ở nhãn, chữ badge và mọi chữ của ô nổi bật; chữ có dấu, emoji thì nhận.
#[tokio::test]
async fn ky_tu_dinh_dang_vo_hinh_bi_tu_choi() {
    const BAD: [char; 12] = [
        '\u{202A}',
        '\u{202E}',
        '\u{2066}',
        '\u{2069}',
        '\u{200B}',
        '\u{200D}',
        '\u{200F}',
        '\u{FEFF}',
        '\u{2060}',
        '\u{00AD}',
        '\u{061C}',
        '\u{E0041}',
    ];
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let ok = add_item(
            &app,
            &menu,
            &v,
            json!({"label": "Khuyến mãi 🎁 ❤️", "url": "/a",
                   "badge": {"text": "Mới ✨", "tone": "new"},
                   "feature": {"title": "Đà Lạt 🌸", "summary": "Ưu đãi"}}),
        )
        .await;
        assert_eq!(ok.status_code(), StatusCode::CREATED, "{}", ok.json());
        let id = ok.json()["data"]["id"].as_str().unwrap().to_owned();
        for bad in BAD {
            let text = format!("a{bad}b");
            for (body, expected) in [
                (json!({"label": text, "url": "/a"}), "label"),
                (
                    json!({"label": "A", "url": "/a", "badge": {"text": text, "tone": "sale"}}),
                    "badge.text",
                ),
                (json!({"label": "A", "url": "/a", "feature": {"title": text}}), "feature.title"),
                (
                    json!({"label": "A", "url": "/a", "feature": {"title": "T", "summary": text}}),
                    "feature.summary",
                ),
            ] {
                let answer = add_item(&app, &menu, "*", body).await;
                assert_eq!(
                    answer.status_code(),
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "{bad:?} {expected}"
                );
                assert_eq!(problem_fields(&answer.json())[0].0, expected, "{bad:?}");
            }
            // Cũng khi sửa.
            let patched = patch_item(&app, &menu, &id, json!({"label": text})).await;
            assert_eq!(patched.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
        }
        // Mục cũ không bị hỏng sau các lần từ chối.
        assert_eq!(read_menu(&app, &menu).await["items"][0]["label"], "Khuyến mãi 🎁 ❤️");
    })
    .await
    .unwrap();
}

pub(super) fn row(label: &str) -> Item {
    Item {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::nil())),
        menu_id: Uuid::nil(),
        parent_id: None,
        position: 0,
        label: label.to_owned(),
        url: Some("/x".to_owned()),
        entry_id: None,
        term_id: None,
        catalog_kind: None,
        catalog_id: None,
        auto_children: None,
        icon: None,
        highlight: None,
        badge_text: None,
        badge_tone: None,
        badge_from: None,
        badge_until: None,
        feature_title: None,
        feature_summary: None,
        feature_url: None,
        feature_file_id: None,
        created_at: Timestamp::now(),
    }
}

/// Dữ liệu vào database bằng đường khác (không qua service) cũng không ra website nếu chữ / link không qua kiểm.
#[test]
fn doc_ra_cong_khai_kiem_lai_chu_va_link() {
    let node = |item: Item| Node { item, children: Vec::new() };
    let mut bad_label = row("Nhãn\u{202E}xấu");
    bad_label.url = Some("/a".into());
    let mut bad_badge = row("Badge xấu");
    bad_badge.badge_text = Some("-50\u{200B}%".into());
    bad_badge.badge_tone = Some("sale".into());
    let mut bad_feature = row("Ô xấu");
    bad_feature.feature_title = Some("Tiêu đề".into());
    bad_feature.feature_summary = Some("ẩn\u{2066}".into());
    let mut bad_link = row("Link ô xấu");
    bad_link.feature_title = Some("Tiêu đề".into());
    bad_link.feature_url = Some("javascript:alert(1)".into());
    let mut good = row("Tốt");
    good.feature_title = Some("Tiêu đề".into());
    good.feature_url = Some("/ok".into());
    good.feature_file_id = Some(Uuid::from_u128(7));

    let out = publish(
        vec![node(bad_label), node(bad_badge), node(bad_feature), node(bad_link), node(good)],
        &Live::default(),
        Timestamp::now(),
    );
    let labels: Vec<_> = out.iter().map(|n| n.label.as_str()).collect();
    // Nhãn xấu: bỏ cả mục. Badge / ô xấu: mục còn, phần xấu mất.
    assert_eq!(labels, ["Badge xấu", "Ô xấu", "Link ô xấu", "Tốt"]);
    assert!(out[0].badge.is_none());
    assert!(out[1].feature.is_none());
    assert!(out[2].feature.is_none());
    let feature = out[3].feature.as_ref().unwrap();
    assert_eq!(feature.url.as_deref(), Some("/ok"));
    assert_eq!(feature.image_file_id, Some(Uuid::from_u128(7)));
}

/// Tải một ảnh PNG 1×1 lên module `files` thật, trả id.
pub(crate) async fn upload_png(app: &TestApp) -> String {
    upload_as(app, "ada").await
}

/// Như [`upload_png`], do `who` tải.
pub(super) async fn upload_as(app: &TestApp, who: &str) -> String {
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let start = json!({"name": "o.png", "content_type": "image/png", "size": PNG.len()});
    let answer = app.post("/api/v1/files/uploads").token(who).json(start).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    let upload = answer.json()["data"]["id"].as_str().unwrap().to_owned();
    let uri = format!("/api/v1/files/uploads/{upload}");
    let parts = app.get(&format!("{uri}/parts")).token(who).send().await.unwrap().json();
    let url = parts["data"][0]["target"]["url"].as_str().unwrap().to_owned();
    app.put(&url).bytes(PNG.to_vec()).send().await.unwrap();
    let done = app.post(&format!("{uri}/complete")).token(who).send().await.unwrap();
    assert_eq!(done.status_code(), StatusCode::OK, "{}", done.json());
    done.json()["data"]["file"]["id"].as_str().unwrap().to_owned()
}

/// Ảnh của ô: địa chỉ chỉ có khi file công khai, và tải được khi không đăng nhập; ô vẫn hiện khi ảnh chưa công khai.
#[tokio::test]
async fn anh_cua_o_co_dia_chi_khi_file_cong_khai() {
    TestDatabase::run(async |test| {
        let mut who = EDITOR.to_vec();
        who.extend(["files.upload", "files.share", "files.share_permanent"]);
        let app = TestApp::builder(test)
            .setting("APP_MENUS_PUBLIC_CACHE_SECONDS", "0")
            .user("ada", ADA, &who)
            .module(autoxide_files::module())
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (menu, v) = header_menu(&app).await;
        let file = upload_png(&app).await;
        let feature = json!({"title": "Ô", "image_file_id": file});
        let added =
            add_item(&app, &menu, &v, json!({"label": "A", "url": "/a", "feature": feature})).await;
        assert_eq!(added.status_code(), StatusCode::CREATED, "{}", added.json());
        for public in [false, true, false] {
            let uri = format!("/api/v1/files/{file}/public");
            let request = if public { app.put(&uri) } else { app.delete(&uri) };
            assert!(request.token("ada").send().await.unwrap().status_code().is_success());
            let shown = public_items(&app).await[0]["feature"].clone();
            assert_eq!(shown["image_file_id"], json!(file));
            assert_eq!(shown["image_url"].is_string(), public, "{shown}");
            assert_eq!(shown["image"].is_object(), public, "{shown}");
            if public {
                assert_eq!(shown["image"]["url"], shown["image_url"]);
                assert!(shown["image"]["sizes"].is_array(), "{shown}");
                let url = shown["image_url"].as_str().unwrap();
                let image = app.get(url).send().await.unwrap();
                assert_eq!(image.status_code(), StatusCode::OK);
                assert_eq!(image.header("content-type"), "image/png");
            }
        }
    })
    .await
    .unwrap();
}

/// Menu giữ ảnh của nó: file gắn vào menu khi người sửa xem được, mục bỏ ảnh hay menu bị xoá thì gỡ, file vẫn công khai; người tải lên bị
/// xoá tài khoản thì menu còn ảnh (luật của `files` với file có liên kết). Người sửa không xem được file thì menu vẫn lưu, người xem được sửa sau thì gắn.
#[tokio::test]
async fn menu_giu_anh_cua_no() {
    TestDatabase::run(async |test| {
        let mut who = EDITOR.to_vec();
        who.extend(["files.upload", "files.share", "files.share_permanent"]);
        let app = TestApp::builder(test)
            .user("ada", ADA, &who)
            .user("cam", CAM, &["menus.read", "menus.write"])
            .module(autoxide_files::module())
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (menu, _) = header_menu(&app).await;
        let (first, second) = (upload_png(&app).await, upload_png(&app).await);
        let held = async || {
            let attachments = app.api::<dyn autoxide_files::api::Attachments>().unwrap();
            let record = autoxide_files::api::RecordKey::new("menus.menu", &menu).unwrap();
            let tenant = app.default_tenant();
            let linked = crate::pictures::linked(attachments.as_ref(), &tenant, &record).await;
            linked.unwrap().iter().map(Uuid::to_string).collect::<Vec<_>>()
        };
        let item =
            json!({"label": "A", "url": "/a", "feature": {"title": "Ô", "image_file_id": first}});
        let uri = format!("/api/v1/menus/{menu}/items");
        let added = app.post(&uri).token("cam").header("if-match", "*").json(item);
        let added = added.send().await.unwrap();
        assert_eq!(added.status_code(), StatusCode::CREATED, "{}", added.json());
        let id = added.json()["data"]["id"].as_str().unwrap().to_owned();
        assert!(held().await.is_empty(), "cam không xem được file của ada");
        patch_item(&app, &menu, &id, json!({"label": "B"})).await;
        assert_eq!(held().await, std::slice::from_ref(&first));

        let other = json!({"feature": {"title": "Ô", "image_file_id": second}});
        patch_item(&app, &menu, &id, other).await;
        assert_eq!(held().await, std::slice::from_ref(&second));
        let gone =
            app.delete(&format!("/api/v1/menus/{menu}")).token("ada").header("if-match", "*");
        assert!(gone.send().await.unwrap().status_code().is_success());
        assert!(held().await.is_empty());
        let files = app.get(&format!("/api/v1/files/{second}")).token("ada").send().await.unwrap();
        assert_eq!(files.status_code(), StatusCode::OK, "file vẫn ở thư viện");
    })
    .await
    .unwrap();
}
