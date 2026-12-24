//! Quyền từng việc, cách ly khách, bảng đúng luật.

use autoxide_testkit::{cursor_leak_check, leak_check};

use super::*;

/// Mỗi permission mở đúng việc của nó: người thiếu quyền nhận 403, dữ liệu không đổi.
#[tokio::test]
async fn quyen_tung_viec() {
    TestDatabase::run(async |test| {
        let mut builder = TestApp::builder(test).user("ada", ADA, &ALL);
        // Mỗi người có `catalog.read` và đúng một quyền ghi.
        for (at, name) in ALL.iter().enumerate().skip(1) {
            builder = builder.user(name, 0x100 + at as u128, &["catalog.read", name]);
        }
        let app = builder
            .user("none", 0x999, &["content.read"])
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        let brand = ok(&app, "POST", "/brands", Some(json!({"name": "Hãng"}))).await;
        let category = ok(
            &app,
            "POST",
            "/categories",
            Some(json!({"translations": [{"locale": "vi", "name": "Bếp"}]})),
        )
        .await;
        let (uri, variant) = (format!("/products/{}", id(&made)), id(&made["variants"][0]));
        let (brand, category) =
            (format!("/brands/{}", id(&brand)), format!("/categories/{}", id(&category)));
        let kind = json!({"kind": "number", "code": "nang", "names": {"vi": "Nặng"}});
        let attribute =
            format!("/attributes/{}", id(&ok(&app, "POST", "/attributes", Some(kind)).await));
        let price = Some(json!({"amount_minor": 1000}));
        let draft = json!({"kind": "service", "translations": [{"locale": "vi", "name": "Nháp"}]});
        let named = Some(json!({"name": "Hãng 2"}));
        let mut bundle = simple("Bộ", "COMBO");
        bundle["kind"] = json!("bundle");
        let bundle = ok(&app, "POST", "/products", Some(bundle)).await;
        let slot = id(&bundle["variants"][0]);
        let components = format!("/products/{}/variants/{slot}/components", id(&bundle));
        // (quyền đủ, lệnh)
        let commands: Vec<(&str, &str, String, Option<Value>)> = vec![
            ("catalog.write", "POST", "/products".into(), Some(draft)),
            ("catalog.write", "PATCH", uri.clone(), Some(json!({"tax_category": "vat.reduced"}))),
            ("catalog.write", "PUT", format!("{uri}/images"), Some(json!({"file_ids": []}))),
            (
                "catalog.write",
                "POST",
                format!("{uri}/variants"),
                Some(json!({"options": {"size": "28"}, "active": false})),
            ),
            (
                "catalog.write",
                "PATCH",
                format!("{uri}/variants/{variant}"),
                Some(json!({"weight_grams": 5})),
            ),
            (
                "catalog.write",
                "PATCH",
                format!("{uri}/attributes"),
                Some(json!({"values": {"nang": 1}})),
            ),
            (
                "catalog.write",
                "PATCH",
                format!("{uri}/variants/{variant}/attributes"),
                Some(json!({"values": {"nang": null}})),
            ),
            (
                "catalog.write",
                "PATCH",
                format!("{uri}/attributes"),
                Some(json!({"values": {"nang": null}})),
            ),
            (
                "catalog.manage",
                "POST",
                "/attributes".into(),
                Some(json!({"kind": "text", "names": {"vi": "Áo"}})),
            ),
            ("catalog.manage", "PATCH", attribute.clone(), Some(json!({"sort_order": 1}))),
            ("catalog.manage", "DELETE", attribute.clone(), None),
            (
                "catalog.prices.write",
                "PUT",
                format!("{uri}/variants/{variant}/price"),
                price.clone(),
            ),
            (
                "catalog.prices.write",
                "DELETE",
                format!("{uri}/variants/{variant}/price?currency=EUR"),
                None,
            ),
            ("catalog.publish", "POST", format!("{uri}/put-on-sale"), None),
            ("catalog.publish", "POST", format!("{uri}/stop-selling"), None),
            ("catalog.manage", "POST", "/brands".into(), named.clone()),
            ("catalog.manage", "PATCH", brand.clone(), Some(json!({"slug": "hang-moi"}))),
            ("catalog.manage", "DELETE", brand, None),
            (
                "catalog.manage",
                "POST",
                "/categories".into(),
                Some(json!({"translations": [{"locale": "vi", "name": "Áo"}]})),
            ),
            ("catalog.manage", "PATCH", category.clone(), Some(json!({"sort_order": 1}))),
            (
                "catalog.manage",
                "POST",
                format!("{category}/move"),
                Some(json!({"parent_id": null})),
            ),
            ("catalog.write", "PUT", format!("{uri}/related"), Some(json!({"similar": []}))),
            ("catalog.write", "PUT", components, Some(json!({"components": []}))),
            ("catalog.write", "PUT", format!("{uri}/seo/vi"), Some(json!({"meta_title": "x"}))),
            ("catalog.manage", "PUT", format!("{category}/seo/vi"), Some(json!({"noindex": true}))),
            ("catalog.manage", "PUT", format!("{category}/image"), Some(json!({"file_id": null}))),
            ("catalog.manage", "DELETE", category, None),
        ];
        for (needed, method, target, body) in commands {
            for who in ALL.iter().skip(1).chain(&["none"]).filter(|who| **who != needed) {
                let (status, answer) = send(&app, who, method, &target, "*", body.clone()).await;
                assert_eq!(
                    (status, answer["code"].as_str()),
                    (StatusCode::FORBIDDEN, Some("permission_denied")),
                    "{who} {method} {target}: {answer}"
                );
            }
            let (status, answer) = send(&app, needed, method, &target, "*", body).await;
            assert!(status.is_success(), "{needed} {method} {target}: {status} {answer}");
        }
        // Đặt giá lúc tạo sản phẩm hay biến thể cần cả hai quyền: `catalog.write` một mình không lách được.
        for (target, body) in [
            ("/products".to_owned(), simple("Áo", "AO")),
            (
                format!("{uri}/variants"),
                json!({"options": {"size": "28"}, "price": {"amount_minor": 1}}),
            ),
        ] {
            for who in ["catalog.write", "catalog.prices.write"] {
                let (status, _) = send(&app, who, "POST", &target, "*", Some(body.clone())).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{who} {target}");
            }
        }
        // Đọc: cần `catalog.read`; không đăng nhập thì 401. Thùng rác: khôi phục và xoá hẳn cần `catalog.delete`.
        for target in [
            "/products",
            "/bundles",
            &uri,
            "/categories",
            "/brands",
            "/attributes",
            "/trash/products",
        ] {
            assert_eq!(
                send(&app, "none", "GET", target, "*", None).await.0,
                StatusCode::FORBIDDEN,
                "{target}"
            );
            let anonymous = app.get(&format!("/api/v1/catalog{target}")).send().await.unwrap();
            assert_eq!(anonymous.status_code(), StatusCode::UNAUTHORIZED, "{target}");
        }
        let gone = format!(
            "/products/{}",
            id(&ok(&app, "POST", "/products", Some(simple("Bỏ", "BO"))).await)
        );
        for (method, target) in [
            ("DELETE", gone.clone()),
            ("POST", format!("/trash{gone}/restore")),
            ("DELETE", gone.clone()),
            ("DELETE", format!("/trash{gone}")),
        ] {
            for who in ["catalog.write", "catalog.publish", "catalog.manage"] {
                assert_eq!(
                    send(&app, who, method, &target, "*", None).await.0,
                    StatusCode::FORBIDDEN,
                    "{who} {method} {target}"
                );
            }
            let (status, answer) = send(&app, "catalog.delete", method, &target, "*", None).await;
            assert!(status.is_success(), "{method} {target}: {answer}");
        }
    })
    .await
    .unwrap();
}

/// Khách B không đọc, sửa, tìm hay đoán được gì của khách A, kể cả khi A ở cùng database; SKU, slug không đụng nhau.
#[tokio::test]
async fn cach_ly_khach() {
    TestDatabase::run(async |test| {
        let marker = "bi-mat-cua-a";
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .tenant_dedicated("c")
            .user_in("a", "ada", 1, &ALL)
            .user_in("b", "bea", 2, &ALL)
            .user_in("c", "cee", 3, &ALL)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let category = ok(
            &app,
            "POST",
            "/categories",
            Some(json!({"translations": [{"locale": "vi", "name": marker}]})),
        )
        .await;
        let brand = ok(&app, "POST", "/brands", Some(json!({"name": marker}))).await;
        let mut body = simple(marker, "BI-MAT");
        body["category_ids"] = json!([category["id"]]);
        body["brand_id"] = brand["id"].clone();
        let product = on_sale(&app, "ada", body.clone()).await;
        let trashed = ok(&app, "POST", "/products", Some(simple(marker, "THUNG-RAC"))).await;
        ok(&app, "DELETE", &format!("/products/{}", id(&trashed)), None).await;
        let rule = json!({"kind": "min_age", "years": 16, "reason": marker, "category_id": category["id"]});
        let rule = ok(&app, "POST", "/rules", Some(rule)).await;
        let paper = json!({"kind": "giay", "number": marker, "issuer": marker, "note": marker, "product_ids": [product["id"]]});
        let paper = ok(&app, "POST", "/documents", Some(paper)).await;
        let uri = format!("/products/{}", id(&product));
        for who in ["bea", "cee"] {
            for value in [&product, &trashed, &category, &brand, &rule, &paper] {
                let leaks = leak_check(&app, who, marker, &[("id", id(value))]).await.unwrap();
                assert_eq!(leaks, Vec::<String>::new());
            }
            let variant = format!("{uri}/variants/{}", id(&product["variants"][0]));
            for (method, target, sent) in [
                ("PATCH", uri.clone(), Some(json!({"tax_category": "x"}))),
                ("PATCH", variant.clone(), Some(json!({"active": false}))),
                ("PUT", format!("{variant}/price"), Some(json!({"amount_minor": 1}))),
                ("POST", format!("{uri}/stop-selling"), None),
                ("DELETE", uri.clone(), None),
                ("POST", format!("/trash/products/{}/restore", id(&trashed)), None),
                ("DELETE", format!("/trash/products/{}", id(&trashed)), None),
                ("PUT", format!("{uri}/seo/vi"), Some(json!({}))),
                ("PUT", format!("{uri}/related"), Some(json!({"similar": []}))),
                ("PUT", format!("{variant}/components"), Some(json!({"components": []}))),
                ("PUT", format!("/categories/{}/seo/vi", id(&category)), Some(json!({}))),
                ("PUT", format!("/brands/{}/logo", id(&brand)), Some(json!({"file_id": null}))),
                ("DELETE", format!("/categories/{}", id(&category)), None),
                ("DELETE", format!("/brands/{}", id(&brand)), None),
                ("PUT", format!("/categories/{}/rule-groups", id(&category)), Some(json!({"groups": []}))),
                ("DELETE", format!("/rules/{}", id(&rule)), None),
                ("PATCH", format!("/documents/{}", id(&paper)), Some(json!({"note": "x"}))),
                ("POST", format!("/documents/{}/confirm", id(&paper)), None),
                ("POST", format!("/documents/{}/withdraw", id(&paper)), None),
                ("DELETE", format!("/documents/{}", id(&paper)), None),
                ("PUT", format!("{uri}/label-exemption"), Some(json!({"reason": null}))),
            ] {
                let (status, answer) = send(&app, who, method, &target, "*", sent).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{who} {method} {target}: {answer}");
            }
            // Danh mục, thương hiệu của khách khác báo như không có; cùng SKU, cùng slug thì tạo được.
            let (status, answer) =
                send(&app, who, "POST", "/products", "*", Some(body.clone())).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
            let own = ok_as(&app, who, "POST", "/products", Some(simple(marker, "BI-MAT"))).await;
            assert_eq!(own["translations"][0]["slug"], marker);
            ok_as(&app, who, "DELETE", &format!("/products/{}", id(&own)), None).await;
            ok_as(&app, who, "DELETE", &format!("/trash/products/{}", id(&own)), None).await;
        }
        // Con trỏ phân trang của khách A không mở được gì ở khách B. Mỗi danh sách cần hai dòng mới có con trỏ.
        ok(&app, "POST", "/products", Some(simple(marker, "BI-MAT-2"))).await;
        ok(&app, "POST", "/brands", Some(json!({"name": format!("{marker} hai")}))).await;
        let ids = [("id", id(&product)), ("id", id(&brand))];
        let (leaks, tried) = cursor_leak_check(&app, "ada", "bea", marker, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        assert!(tried >= 2, "{tried}");
        assert_eq!(ok(&app, "GET", &uri, None).await, product);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bang_dung_luat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let connection = test.connect().await.unwrap();
        let names = app.module_names();
        let ownership =
            autoxide_testkit::schema_ownership_violations(&connection, &names).await.unwrap();
        assert_eq!(ownership, Vec::<String>::new());
        let snapshot = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        let tenancy =
            autoxide_testkit::schema_tenancy_violations(&snapshot, &app.control_plane_tables());
        assert_eq!(tenancy, Vec::<String>::new());
    })
    .await
    .unwrap();
}
