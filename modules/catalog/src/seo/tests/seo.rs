//! Thẻ SEO: kiểm đầu vào, giữ khi sửa chữ, canonical của chính trang đi theo slug.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use super::setting;
use crate::tests::categories::category;
use crate::tests::{app, id, ok, on_sale, pan, problems, public, refused, send};

#[tokio::test]
async fn seo_san_pham_va_danh_muc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let url = "https://example.com";
        assert_eq!(setting(&app, "content.site_url", url).await, StatusCode::OK);
        let made = on_sale(&app, "ada", pan()).await;
        let uri = format!("/products/{}", id(&made));
        let seo = json!({"meta_title": " Chảo tốt ", "meta_description": "Mô tả", "canonical_url": "https://example.com/san-pham/chao-gang", "noindex": true});
        let set = ok(&app, "PUT", &format!("{uri}/seo/vi"), Some(seo)).await;
        assert_ne!(set["version"], made["version"]);
        assert_eq!(set["translations"][1]["seo"]["meta_title"], "Chảo tốt");
        assert_eq!(set["translations"][0]["seo"]["meta_title"], "", "ngôn ngữ kia không đổi");
        // Đổi tên, slug: SEO giữ nguyên, canonical của chính trang theo địa chỉ mới.
        let renamed = json!({"translations": [{"locale": "vi", "name": "Chảo", "slug": "chao"}]});
        ok(&app, "PATCH", &uri, Some(renamed)).await;
        let (_, page) = public(&app, "/products/chao?locale=vi").await;
        assert_eq!(
            page["data"]["seo"],
            json!({"meta_title": "Chảo tốt", "meta_description": "Mô tả", "canonical_url": "https://example.com/san-pham/chao", "noindex": true})
        );
        // Lưu bằng địa chỉ cũ của chính nó: ra địa chỉ hiện tại. Trỏ trang khác thì giữ nguyên.
        for (sent, shown) in [
            ("/san-pham/chao-gang", "/san-pham/chao"),
            ("/san-pham/khac", "/san-pham/khac"),
            ("https://khac.example/san-pham/chao", "https://khac.example/san-pham/chao"),
            ("", ""),
        ] {
            let body = json!({"canonical_url": sent});
            let set = ok(&app, "PUT", &format!("{uri}/seo/vi"), Some(body)).await;
            assert_eq!(set["translations"][1]["seo"]["canonical_url"], shown);
            assert_eq!(set["translations"][1]["seo"]["meta_title"], "", "thay cả SEO");
        }
        for (body, problem) in [
            (json!({"meta_title": "x".repeat(301)}), "meta_title:length"),
            (json!({"meta_title": "a\u{202e}b"}), "meta_title:characters"),
            (json!({"canonical_url": "javascript:alert(1)"}), "canonical_url:format"),
            (json!({"canonical_url": "//evil.example"}), "canonical_url:format"),
        ] {
            let answer =
                refused(&app, "PUT", &format!("{uri}/seo/vi"), Some(body), (422, "validation_failed"))
                    .await;
            assert_eq!(problems(&answer), [problem]);
        }
        let none = refused(&app, "PUT", &format!("{uri}/seo/fr"), Some(json!({})), (422, "validation_failed")).await;
        assert_eq!(problems(&none), ["locale:not_found"]);

        let pans = format!("/categories/{}", category(&app, "Chảo", None).await);
        let before = ok(&app, "GET", &pans, None).await;
        let body = json!({"meta_title": "Mọi loại chảo", "canonical_url": "/danh-muc/chao"});
        let set = ok(&app, "PUT", &format!("{pans}/seo/vi"), Some(body)).await;
        assert_ne!(set["version"], before["version"]);
        let renamed = json!({"translations": [{"locale": "vi", "name": "Chảo", "slug": "chao-2"}]});
        ok(&app, "PATCH", &pans, Some(renamed)).await;
        let (_, page) = public(&app, "/categories/chao-2?locale=vi").await;
        assert_eq!(page["data"]["seo"]["meta_title"], "Mọi loại chảo");
        assert_eq!(page["data"]["seo"]["canonical_url"], "/danh-muc/chao-2");
    })
    .await
    .unwrap();
}

/// Quyền, phiên bản và phạm vi như mọi lệnh sửa khác.
#[tokio::test]
async fn quyen_va_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let product = ok(&app, "POST", "/products", Some(pan())).await;
        let brand = ok(&app, "POST", "/brands", Some(json!({"name": "Mộc"}))).await;
        let file = uuid::Uuid::now_v7();
        let commands: Vec<(String, Value)> = vec![
            (format!("/products/{}/seo/vi", id(&product)), json!({})),
            (format!("/products/{}/images/{file}/alts", id(&product)), json!({"alts": {}})),
            (format!("/categories/{}/seo/vi", category(&app, "Bếp", None).await), json!({})),
            (
                format!("/categories/{}/image", category(&app, "Chảo", None).await),
                json!({"file_id": null}),
            ),
            (format!("/brands/{}/logo", id(&brand)), json!({"file_id": null})),
        ];
        for (uri, body) in commands {
            let (status, _) = send(&app, "bob", "PUT", &uri, "*", Some(body.clone())).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
            let (status, _) = send(&app, "ada", "PUT", &uri, "1", Some(body)).await;
            assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{uri}");
        }
    })
    .await
    .unwrap();
}
