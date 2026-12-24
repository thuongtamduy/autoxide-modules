//! Tiền tố địa chỉ ba tầng, và đổi tiền tố thì địa chỉ cũ chuyển hướng.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use super::{at, at_site, deliver, setting, stored};
use crate::tests::{Tree, app, id, ok, on_sale, pan, public, refused, simple};

#[tokio::test]
async fn doi_tien_to_thi_dia_chi_cu_chuyen_huong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", pan()).await;
        let uri = format!("/products/{}", id(&made));
        let renamed = json!({"translations": [{"locale": "vi", "name": "Chảo", "slug": "chao"}]});
        ok(&app, "PATCH", &uri, Some(renamed)).await;
        deliver(&app).await;
        assert_eq!(setting(&app, "catalog.product_prefix", "/shop/hang").await, StatusCode::OK);
        assert_eq!(at(&app, "/shop/hang/chao").await, "product");
        let (_, page) = public(&app, "/products/chao?locale=vi").await;
        assert_eq!(page["data"]["href"], "/shop/hang/chao");
        assert_eq!(at(&app, "/san-pham/chao").await, "301 /shop/hang/chao");
        // Slug cũ dưới tiền tố cũ: vẫn một bước.
        assert_eq!(at(&app, "/san-pham/chao-gang").await, "301 /shop/hang/chao");
        assert_eq!(at(&app, "/en/san-pham/cast-iron-pan").await, "301 /en/shop/hang/cast-iron-pan");
        assert_eq!(at(&app, "/san-pham/khong-co").await, "404");
        deliver(&app).await;
        assert_eq!(setting(&app, "catalog.product_prefix", "/p").await, StatusCode::OK);
        for old in ["/san-pham/chao", "/shop/hang/chao-gang"] {
            assert_eq!(at(&app, old).await, "301 /p/chao", "{old}");
        }
        let list = ok(&app, "GET", "/addresses", None).await;
        let former: Vec<&str> = list["websites"][0]["former_prefixes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one["prefix"].as_str().unwrap())
            .collect();
        assert_eq!(former, ["/shop/hang", "/san-pham"]);
        // Đặt lại tiền tố đầu: địa chỉ ấy lại là trang, không vòng.
        assert_eq!(setting(&app, "catalog.product_prefix", "/san-pham").await, StatusCode::OK);
        assert_eq!(at(&app, "/san-pham/chao").await, "product");
        assert_eq!(at(&app, "/shop/hang/chao").await, "301 /san-pham/chao");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ba_tang_va_cho_trung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id());
        let tree = Tree::planned(root).plant(&app, None).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid(), "category_prefix": "/loai"}});
        assert_eq!(setting(&app, "content.sites", &sites.to_string()).await, StatusCode::OK);
        on_sale(&app, "ada", simple("Áo", "AO")).await;
        deliver(&app).await;
        assert_eq!(setting(&app, "catalog.product_prefix", "/hang").await, StatusCode::OK);
        let own = json!({"a": {"product_prefix": "/p"}, "b": {"product_prefix": "/loai"}});
        // Website B đặt trùng chuyên mục bài viết của nó: từ chối lúc lưu. Đã có sẵn từ trước thì vẫn phải chạy được.
        let refused_now = setting(&app, "catalog.sites", &own.to_string()).await;
        assert_eq!(refused_now, StatusCode::UNPROCESSABLE_ENTITY);
        stored(&app, "catalog.sites", Some(&own.to_string())).await;
        assert_eq!(at(&app, "/hang/ao").await, "product");
        assert_eq!(at_site(&app, "/p/ao", "&site=a").await, "product");
        assert_eq!(at_site(&app, "/san-pham/ao", "&site=a").await, "301 /p/ao");
        // Bỏ phần tự đặt của website B, theo khách, và nói ra chỗ sai.
        assert_eq!(at_site(&app, "/hang/ao", "&site=b").await, "product");
        let list = ok(&app, "GET", "/addresses", None).await;
        assert_eq!(list["websites"][2]["problems"][0]["code"], "catalog.prefix_in_content");
        assert_eq!(list["websites"][1]["product_prefix"], "/p");
        assert_eq!(list["websites"][1]["problems"], json!([]));

        // Từng giá trị sai dạng bị từ chối lúc lưu; trùng giữa hai cài đặt cũng vậy, và `check` nói trước.
        for (name, wrong) in [
            ("catalog.product_prefix", "/"),
            ("catalog.brand_prefix", "Thương hiệu"),
            ("catalog.sites", r#"{"a": {"product_prefix": "/p", "brand_prefix": "/p"}}"#),
            ("catalog.product_prefix", "/danh-muc"),
            ("catalog.product_prefix", "/en/x"),
            ("catalog.brand_prefix", "/bai-viet"),
        ] {
            assert_eq!(setting(&app, name, wrong).await, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
        }
        for (body, status, code) in [
            (json!({"product_prefix": "/danh-muc"}), 422, "catalog.prefix_duplicate"),
            (json!({"product_prefix": "/en/x"}), 422, "catalog.prefix_is_locale"),
            (json!({"brand_prefix": "/bai-viet"}), 422, "catalog.prefix_in_content"),
            (json!({"brand_prefix": "x"}), 422, "validation_failed"),
            (json!({"site": "khong-co"}), 404, "catalog.website_not_found"),
        ] {
            refused(&app, "POST", "/addresses/check", Some(body), (status, code)).await;
        }
        let fine = ok(&app, "POST", "/addresses/check", Some(json!({"site": "a", "product_prefix": "/moi"}))).await;
        assert_eq!(fine["product_prefix"], "/moi");
        assert!(fine["former_prefixes"].to_string().contains("/p\""), "{fine}");
        assert_eq!(at_site(&app, "/p/ao", "&site=a").await, "product", "check không ghi gì");
    })
    .await
    .unwrap();
}

/// Ngôn ngữ mặc định của website bị tắt ở hàng hoá: địa chỉ không tiền tố không còn trang nào, kể cả chuyển hướng.
#[tokio::test]
async fn ngon_ngu_da_tat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        on_sale(&app, "ada", pan()).await;
        assert_eq!(at(&app, "/san-pham/chao-gang").await, "product");
        assert_eq!(setting(&app, "catalog.locales", "en").await, StatusCode::OK);
        assert_eq!(at(&app, "/san-pham/chao-gang").await, "404");
        assert_eq!(at(&app, "/en/san-pham/cast-iron-pan").await, "product");
    })
    .await
    .unwrap();
}
