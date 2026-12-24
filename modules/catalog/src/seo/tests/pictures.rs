//! Ảnh danh mục, logo thương hiệu, chữ mô tả ảnh, với module `files` thật.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::deliver;
use crate::tests::categories::category;
use crate::tests::images::{PNG, app, attached_to, set_public, upload};
use crate::tests::{id, ok, on_sale, pan, problems, public, refused};

async fn picture(app: &TestApp) -> String {
    let file = upload(app, "ada", "image/png", PNG).await;
    set_public(app, &file, true).await;
    file
}

#[tokio::test]
async fn chu_mo_ta_anh_theo_ngon_ngu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", pan()).await;
        let uri = format!("/products/{}", id(&made));
        let (first, second) = (picture(&app).await, picture(&app).await);
        let images = format!("{uri}/images");
        ok(&app, "PUT", &images, Some(json!({"file_ids": [first, second]}))).await;
        let alts = |file: &str| format!("{uri}/images/{file}/alts");
        let texts = json!({"alts": {"vi": " Nhìn từ trên ", "en": "From above"}});
        let set = ok(&app, "PUT", &alts(&first), Some(texts)).await;
        assert_eq!(
            set["image_alts"],
            json!([{"file_id": first, "alts": {"en": "From above", "vi": "Nhìn từ trên"}}])
        );
        let shown = async |uri: &str| {
            let (_, page) = public(&app, uri).await;
            page["data"]["images"]
                .as_array()
                .unwrap()
                .iter()
                .map(|one| one["alt"].clone())
                .collect::<Vec<Value>>()
        };
        assert_eq!(shown("/products/chao-gang?locale=vi").await, ["Nhìn từ trên", ""]);
        assert_eq!(shown("/products/cast-iron-pan?locale=en").await, ["From above", ""]);
        // Đổi thứ tự ảnh: chữ đi theo ảnh. Bỏ ảnh thì bỏ chữ.
        ok(&app, "PUT", &images, Some(json!({"file_ids": [second, first]}))).await;
        assert_eq!(shown("/products/chao-gang?locale=vi").await, ["", "Nhìn từ trên"]);
        ok(&app, "PUT", &images, Some(json!({"file_ids": [second]}))).await;
        let back = ok(&app, "PUT", &images, Some(json!({"file_ids": [second, first]}))).await;
        assert_eq!(back["image_alts"], json!([]));
        for (file, body, expected) in [
            (Uuid::now_v7().to_string(), json!({"alts": {}}), (422, "validation_failed")),
            (first.clone(), json!({"alts": {"fr": "x"}}), (400, "catalog.locale_not_allowed")),
            (first.clone(), json!({"alts": {"vi": "x".repeat(301)}}), (422, "validation_failed")),
        ] {
            refused(&app, "PUT", &alts(&file), Some(body), expected).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn anh_danh_muc_va_logo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pans = category(&app, "Chảo", None).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Mộc"}))).await);
        let (first, second, logo) = (picture(&app).await, picture(&app).await, picture(&app).await);
        let image = format!("/categories/{pans}/image");
        let set = json!({"file_id": first, "alts": {"vi": "Các loại chảo"}});
        ok(&app, "PUT", &image, Some(set)).await;
        ok(&app, "PUT", &format!("/brands/{brand}/logo"), Some(json!({"file_id": logo}))).await;
        let (_, page) = public(&app, "/categories/chao?locale=vi").await;
        assert_eq!(page["data"]["category"]["image"]["alt"], "Các loại chảo");
        assert_eq!(page["data"]["category"]["image"]["file_id"], json!(first));
        let (_, page) = public(&app, "/brands/moc?locale=vi").await;
        let url = page["data"]["logo"]["url"].as_str().unwrap().to_owned();
        assert_eq!(app.get(&url).send().await.unwrap().status_code(), StatusCode::OK);
        // Sửa tên danh mục không mất ảnh; ảnh thôi công khai thì website không thấy.
        let renamed = json!({"translations": [{"locale": "vi", "name": "Chảo các loại"}]});
        let after = ok(&app, "PATCH", &format!("/categories/{pans}"), Some(renamed)).await;
        assert_eq!(after["image_file_id"], json!(first));
        assert_eq!(after["translations"][0]["image_alt"], "Các loại chảo");
        set_public(&app, &first, false).await;
        let (_, page) = public(&app, "/categories/chao?locale=vi").await;
        assert_eq!(page["data"]["category"]["image"], Value::Null);

        // Không gắn được thứ không phải ảnh, không được xem, hay chữ ở ngôn ngữ danh mục không có.
        let private = upload(&app, "cam", "image/png", PNG).await;
        let text = upload(&app, "ada", "text/plain", b"chu").await;
        for (file, code) in [(&private, "not_found"), (&text, "not_image")] {
            for uri in [&image, &format!("/brands/{brand}/logo")] {
                let body = Some(json!({"file_id": file}));
                let answer = refused(&app, "PUT", uri, body, (422, "validation_failed")).await;
                assert_eq!(problems(&answer), [format!("file_id:{code}")]);
            }
        }
        let other = Some(json!({"file_id": first, "alts": {"en": "Pans"}}));
        refused(&app, "PUT", &image, other, (422, "validation_failed")).await;

        // Đổi ảnh, xoá bản ghi: file cũ thôi được giữ.
        ok(&app, "PUT", &image, Some(json!({"file_id": second}))).await;
        assert_eq!(attached_to(&app, "catalog.category", &pans).await, [second]);
        ok(&app, "DELETE", &format!("/categories/{pans}"), None).await;
        ok(&app, "DELETE", &format!("/brands/{brand}"), None).await;
        deliver(&app).await;
        for (kind, id) in [("catalog.category", &pans), ("catalog.brand", &brand)] {
            assert_eq!(attached_to(&app, kind, id).await, Vec::<String>::new(), "{kind}");
        }
    })
    .await
    .unwrap();
}
