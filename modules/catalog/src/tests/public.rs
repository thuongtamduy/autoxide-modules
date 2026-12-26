//! Endpoint công khai: chỉ thứ đang bán, đúng ngôn ngữ, đúng tiền tệ; danh mục ẩn; cache; số câu SQL.

use super::categories::category;
use super::*;

#[tokio::test]
async fn trang_san_pham() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let kitchen = category(&app, "Bếp", None).await;
        let pans = category(&app, "Chảo", Some(&kitchen)).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Bếp Mộc"}))).await);
        let mut body = pan();
        body["category_ids"] = json!([pans]);
        body["brand_id"] = json!(brand);
        body["variants"].as_array_mut().unwrap().push(json!({"sku": "CG28", "options": {"size": "28"}, "active": false}));
        let made = ok(&app, "POST", "/products", Some(body)).await;
        let slug = "/products/chao-gang?locale=vi";
        assert_eq!(public(&app, slug).await.1["code"], "catalog.public_product_not_found", "bản nháp không lộ");
        let uri = format!("/products/{}", id(&made));
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;

        let answer = app.get(&format!("/api/v1/catalog/public{slug}")).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        let (etag, cache) = (answer.header("etag").to_owned(), answer.header("cache-control").to_owned());
        assert!(cache.contains("public"), "{cache}");
        let page = answer.json()["data"].clone();
        assert_eq!((&page["name"], &page["href"], &page["unit"]), (&json!("Chảo gang"), &json!("/san-pham/chao-gang"), &json!("cái")));
        assert_eq!(page["brand"]["href"], "/thuong-hieu/bep-moc");
        let crumbs: Vec<&Value> = page["breadcrumbs"].as_array().unwrap().iter().map(|one| &one["href"]).collect();
        assert_eq!(crumbs, ["/danh-muc/bep", "/danh-muc/chao"]);
        // Biến thể tắt không hiện, và giá trị tuỳ chọn chỉ nó có cũng không.
        let skus: Vec<&Value> = page["variants"].as_array().unwrap().iter().map(|one| &one["sku"]).collect();
        assert_eq!(skus, ["CG26", "CG24"]);
        let sizes: Vec<&Value> = page["options"][0]["values"].as_array().unwrap().iter().map(|one| &one["code"]).collect();
        assert_eq!(sizes, ["26", "24"]);
        assert_eq!(page["variants"][0]["label"], "26 cm");
        assert_eq!(page["variants"][0]["price"], json!({"currency": "VND", "amount_minor": 690_000, "compare_at_minor": null, "tax_included": true, "measure_price": null, "starts_at": null, "ends_at": null}));
        assert_eq!(page["translations"], json!([{"locale": "en", "path": "/san-pham/cast-iron-pan", "href": "/en/san-pham/cast-iron-pan"}]));
        // Không lộ thứ nội bộ.
        for inside in ["tax_category", "org_id", "version", "status"] {
            assert!(page.get(inside).is_none(), "{inside}");
        }
        let same = app.get(&format!("/api/v1/catalog/public{slug}")).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(same.status_code(), StatusCode::NOT_MODIFIED);
        // Tiếng Anh: tên tuỳ chọn thiếu bản dịch thì lấy ngôn ngữ mặc định. Slug tiếng Việt không mở được ở tiếng Anh.
        let (_, english) = public(&app, "/products/cast-iron-pan?locale=en").await;
        assert_eq!((&english["data"]["options"][0]["name"], &english["data"]["variants"][0]["label"]), (&json!("Size"), &json!("26 cm")));
        assert_eq!(public(&app, "/products/chao-gang?locale=en").await.0, StatusCode::NOT_FOUND);

        // Danh mục cha bị ẩn: không còn đường dẫn danh mục, trang sản phẩm vẫn còn.
        ok(&app, "PATCH", &format!("/categories/{kitchen}"), Some(json!({"visible": false}))).await;
        assert_eq!(public(&app, slug).await.1["data"]["breadcrumbs"], json!([]));
        ok(&app, "POST", &format!("{uri}/stop-selling"), None).await;
        assert_eq!(public(&app, slug).await.1["data"]["sale_status"], "discontinued");
        let gone = app.get("/api/v1/catalog/public/products/khong-co?locale=vi").send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::NOT_FOUND);
        assert!(gone.header("cache-control").contains("public"), "404 cũng được cache ngắn");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_sach_cong_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let kitchen = category(&app, "Bếp", None).await;
        let pans = category(&app, "Chảo", Some(&kitchen)).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Bếp Mộc"}))).await);
        let mut body = pan();
        body["category_ids"] = json!([pans]);
        body["brand_id"] = json!(brand);
        on_sale(&app, "ada", body).await;
        on_sale(&app, "ada", simple("Áo thun", "AO")).await;
        ok(&app, "POST", "/products", Some(simple("Nháp", "NH"))).await;
        assert_eq!(public_names(&app, "/products?locale=vi").await, ["Áo thun", "Chảo gang"]);
        assert_eq!(public_names(&app, "/products?locale=en").await, ["Cast iron pan"]);
        assert_eq!(
            public_names(&app, &format!("/products?locale=vi&category={kitchen}")).await,
            ["Chảo gang"]
        );
        assert_eq!(
            public_names(&app, &format!("/products?locale=vi&brand={brand}")).await,
            ["Chảo gang"]
        );
        assert_eq!(public_names(&app, "/products?locale=vi&q=NGUYEN%20khoi").await, ["Chảo gang"]);
        assert_eq!(public_names(&app, "/products?locale=vi&q=nhap").await, Vec::<String>::new());
        let (_, list) = public(&app, "/products?locale=vi&q=chao").await;
        let one = &list["data"][0];
        assert_eq!(
            (&one["price_from"]["amount_minor"], &one["price_to_minor"], &one["variant_count"]),
            (&json!(590_000), &json!(690_000), &json!(2))
        );
        assert_eq!(
            public(&app, "/products?locale=vi&q=a&count=true").await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        for (query, status, code) in [
            ("locale=fr", 400, "catalog.locale_not_allowed"),
            ("locale=x", 400, "catalog.public_locale_invalid"),
            ("locale=vi&site=khong-co", 404, "catalog.site_not_found"),
        ] {
            let (found, body) = public(&app, &format!("/products?{query}")).await;
            assert_eq!((found.as_u16(), body["code"].as_str().unwrap()), (status, code), "{query}");
        }
        // Danh mục ẩn (hay nằm dưới danh mục ẩn) báo như không có, ở mọi endpoint.
        ok(&app, "PATCH", &format!("/categories/{kitchen}"), Some(json!({"visible": false}))).await;
        for uri in [
            "/categories/chao?locale=vi".to_owned(),
            format!("/products?locale=vi&category={pans}"),
            format!("/categories?locale=vi&parent={kitchen}"),
        ] {
            assert_eq!(
                public(&app, &uri).await.1["code"],
                "catalog.public_category_not_found",
                "{uri}"
            );
        }
        assert_eq!(public_names(&app, "/categories?locale=vi").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_muc_va_thuong_hieu_cong_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let kitchen = category(&app, "Bếp", None).await;
        category(&app, "Chảo", Some(&kitchen)).await;
        let first = json!({"sort_order": 0, "translations": [{"locale": "vi", "name": "Áo"}, {"locale": "en", "name": "Shirts"}]});
        ok(&app, "POST", "/categories", Some(first)).await;
        ok(&app, "PATCH", &format!("/categories/{kitchen}"), Some(json!({"sort_order": 9}))).await;
        ok(&app, "POST", "/brands", Some(json!({"name": "Bếp Mộc"}))).await;
        assert_eq!(public_names(&app, "/categories?locale=vi").await, ["Áo", "Bếp"]);
        assert_eq!(public_names(&app, "/categories?locale=en").await, ["Shirts"]);
        assert_eq!(public_names(&app, &format!("/categories?locale=vi&parent={kitchen}")).await, ["Chảo"]);
        let (_, page) = public(&app, "/categories/chao?locale=vi").await;
        assert_eq!((&page["data"]["category"]["name"], &page["data"]["parents"][0]["name"]), (&json!("Chảo"), &json!("Bếp")));
        assert_eq!(public(&app, "/categories/chao?locale=en").await.0, StatusCode::NOT_FOUND);
        assert_eq!(public(&app, "/brands/bep-moc?locale=en").await.1["data"]["href"], "/en/thuong-hieu/bep-moc");
        assert_eq!(public(&app, "/brands/x?locale=vi").await.1["code"], "catalog.public_brand_not_found");
    })
    .await
    .unwrap();
}

/// Website chỉ hiện giá ở tiền tệ bán của khách; đổi cài đặt sang tiền chưa có giá thì sản phẩm biến mất chứ không hiện sai giá.
#[tokio::test]
async fn tien_te_ban_theo_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", simple("Áo", "AO")).await;
        let set = async |value: &str| {
            let uri = "/api/v1/kernel/settings/catalog.currency";
            app.put(uri).token("ada").json(json!({"value": value})).send().await.unwrap().status_code()
        };
        assert_eq!(set("XYZ").await, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(set("USD").await, StatusCode::OK);
        assert_eq!(public_names(&app, "/products?locale=vi").await, Vec::<String>::new());
        assert_eq!(public(&app, "/products/ao?locale=vi").await.0, StatusCode::NOT_FOUND);
        let price = format!("/products/{}/variants/{}/price", id(&made), id(&made["variants"][0]));
        // Giá thêm vào lấy tiền tệ mới làm mặc định; giá ngoài VND không bị đòi gồm thuế.
        let full = ok(&app, "PUT", &price, Some(json!({"amount_minor": 450, "tax_included": false}))).await;
        assert_eq!(full["variants"][0]["prices"].as_array().unwrap().len(), 2);
        let (_, list) = public(&app, "/products?locale=vi").await;
        assert_eq!(list["data"][0]["price_from"], json!({"currency": "USD", "amount_minor": 450, "compare_at_minor": null, "tax_included": false, "measure_price": null, "starts_at": null, "ends_at": null}));
    })
    .await
    .unwrap();
}

/// Khách bán USD đổi sang VND: giá VND chưa gồm thuế có sẵn không được hiện cho người mua, cũng không trả cho module đơn hàng. Sản phẩm
/// đang bán sửa dần cho đủ được, nhưng không sửa cho thiếu thêm được.
#[tokio::test]
async fn doi_sang_vnd_khong_hien_gia_chua_thue() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let set = async |value: &str| {
            let uri = "/api/v1/kernel/settings/catalog.currency";
            let put = app.put(uri).token("ada").json(json!({"value": value}));
            assert_eq!(put.send().await.unwrap().status_code(), StatusCode::OK);
        };
        set("USD").await;
        let mut body = pan();
        for (at, currency) in [(0, "USD"), (1, "USD")] {
            body["variants"][at]["price"] =
                json!({"amount_minor": 2500, "currency": currency, "tax_included": false});
        }
        let made = on_sale(&app, "ada", body).await;
        let uri = format!("/products/{}", id(&made));
        let price = |at: usize| format!("{uri}/variants/{}/price", id(&made["variants"][at]));
        let untaxed =
            Some(json!({"amount_minor": 690_000, "currency": "VND", "tax_included": false}));
        for at in [0, 1] {
            ok(&app, "PUT", &price(at), untaxed.clone()).await;
        }
        assert_eq!(public_names(&app, "/products?locale=vi").await, ["Chảo gang"]);
        set("VND").await;
        assert_eq!(public_names(&app, "/products?locale=vi").await, Vec::<String>::new());
        assert_eq!(public(&app, "/products/chao-gang?locale=vi").await.0, StatusCode::NOT_FOUND);
        let catalog = app.api::<dyn crate::api::Catalog>().unwrap();
        let tenant = app.tenant("default").await.unwrap();
        let ids: Vec<Uuid> = [0, 1].map(|at| id(&made["variants"][at]).parse().unwrap()).to_vec();
        let query = crate::api::PriceQuery::new(
            autoxide_kernel::tenancy::root_of(tenant.id()),
            autoxide_kernel::currency::Currency::VND,
            &ids,
        );
        assert!(catalog.list_prices(&tenant, query).await.unwrap().is_empty());

        // Sửa thứ không liên quan, sửa từng giá: được. Bỏ hẳn giá: thiếu thêm một thứ nên không được.
        ok(&app, "PATCH", &uri, Some(json!({"tax_category": "vat.reduced"}))).await;
        refused(
            &app,
            "DELETE",
            &format!("{}?currency=VND", price(0)),
            None,
            (409, "catalog.not_ready"),
        )
        .await;
        ok(&app, "PUT", &price(0), Some(json!({"amount_minor": 690_000}))).await;
        // Mới một cỡ có giá đúng: website chỉ hiện cỡ đó.
        let (_, page) = public(&app, "/products/chao-gang?locale=vi").await;
        assert_eq!(page["data"]["variants"].as_array().unwrap().len(), 1);
        assert_eq!(catalog.list_prices(&tenant, query).await.unwrap().len(), 1);
        refused(&app, "PUT", &price(0), untaxed, (409, "catalog.not_ready")).await;
        // Tắt cỡ bán được duy nhất là gỡ sản phẩm khỏi website: phải ngừng bán.
        let only = format!("{uri}/variants/{}", id(&made["variants"][0]));
        refused(&app, "PATCH", &only, Some(json!({"active": false})), (409, "catalog.not_ready"))
            .await;
        // Mở bán lại thì đòi đủ.
        refused(&app, "POST", &format!("{uri}/put-on-sale"), None, (409, "catalog.not_ready"))
            .await;
        ok(&app, "PUT", &price(1), Some(json!({"amount_minor": 590_000}))).await;
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_cau_sql_khong_theo_so_san_pham() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let parent = category(&app, "Bếp", None).await;
        for number in 0..8 {
            let mut body = simple(&format!("Áo {number}"), &format!("AO{number}"));
            body["category_ids"] = json!([parent]);
            let brand = json!({"name": format!("Hãng {number}")});
            body["brand_id"] = ok(&app, "POST", "/brands", Some(brand)).await["id"].clone();
            on_sale(&app, "ada", body).await;
        }
        for uri in [
            "/products?locale=vi".to_owned(),
            "/products?locale=vi&sort=price".to_owned(),
            format!("/products?locale=vi&category={parent}&sort=price&order=desc&price_min=1&q=ao"),
            // Xếp theo mức khớp: thêm tối đa một câu mỗi tầng khi tầng trước chưa đủ trang; ở đây tầng đầu luôn đủ.
            format!("/products?locale=vi&category={parent}&q=ao"),
        ] {
            let cost = async |limit: u32| {
                let uri = format!("/api/v1/catalog/public{uri}&limit={limit}");
                let (answer, statements) = app.statements(app.get(&uri).send()).await;
                assert_eq!(
                    answer.unwrap().json()["data"].as_array().unwrap().len(),
                    limit as usize
                );
                statements.len()
            };
            assert_eq!(cost(1).await, cost(7).await, "{uri}");
        }
    })
    .await
    .unwrap();
}
