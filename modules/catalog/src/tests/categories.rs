//! Danh mục (cây, thứ tự, chữ) và thương hiệu.

use super::*;

/// Danh mục tên `name` dưới `parent`, trả id.
pub(crate) async fn category(app: &TestApp, name: &str, parent: Option<&str>) -> String {
    let body = json!({"parent_id": parent, "translations": [{"locale": "vi", "name": name}]});
    id(&ok(app, "POST", "/categories", Some(body)).await)
}

#[tokio::test]
async fn cay_danh_muc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut chain = vec![category(&app, "Cấp 1", None).await];
        for level in 2..=5 {
            chain.push(
                category(&app, &format!("Cấp {level}"), chain.last().map(String::as_str)).await,
            );
        }
        let under =
            json!({"parent_id": chain[4], "translations": [{"locale": "vi", "name": "Cấp 6"}]});
        refused(&app, "POST", "/categories", Some(under), (409, "catalog.category_too_deep")).await;
        let to = |parent: Option<&str>| Some(json!({"parent_id": parent}));
        let first = format!("/categories/{}/move", chain[0]);
        refused(&app, "POST", &first, to(Some(&chain[2])), (409, "catalog.category_cycle")).await;
        refused(&app, "POST", &first, to(Some(&chain[0])), (409, "catalog.category_cycle")).await;
        let other = category(&app, "Khác", None).await;
        refused(&app, "POST", &first, to(Some(&other)), (409, "catalog.category_too_deep")).await;
        let missing = Uuid::now_v7().to_string();
        refused(&app, "POST", &first, to(Some(&missing)), (422, "validation_failed")).await;
        // Chuyển nhánh ba cấp sang danh mục khác: vừa đủ sâu.
        ok(&app, "POST", &format!("/categories/{}/move", chain[2]), to(Some(&other))).await;
        refused(
            &app,
            "DELETE",
            &format!("/categories/{other}"),
            None,
            (409, "catalog.category_has_children"),
        )
        .await;
        ok(&app, "DELETE", &format!("/categories/{}", chain[4]), None).await;
        refused(
            &app,
            "GET",
            &format!("/categories/{}", chain[4]),
            None,
            (404, "catalog.category_not_found"),
        )
        .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thu_tu_chu_va_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, b, c) = (
            category(&app, "A", None).await,
            category(&app, "B", None).await,
            category(&app, "C", None).await,
        );
        ok(&app, "PATCH", &format!("/categories/{a}"), Some(json!({"sort_order": 5}))).await;
        let names = async |uri: &str| -> Vec<String> {
            let (_, body) = send(&app, "bob", "GET", uri, "*", None).await;
            body["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|one| one["translations"][0]["name"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(names("/categories?root=true").await, ["B", "C", "A"]);
        ok(&app, "POST", &format!("/categories/{c}/move"), Some(json!({"parent_id": b}))).await;
        assert_eq!(names("/categories?root=true").await, ["B", "A"]);
        assert_eq!(names(&format!("/categories?parent_id={b}")).await, ["C"]);
        refused(
            &app,
            "GET",
            &format!("/categories?root=true&parent_id={b}"),
            None,
            (422, "validation_failed"),
        )
        .await;
        // Slug duy nhất trong một ngôn ngữ; cùng slug ở ngôn ngữ khác thì được.
        let taken = json!({"translations": [{"locale": "vi", "name": "a"}]});
        refused(&app, "POST", "/categories", Some(taken), (409, "catalog.category_slug_taken"))
            .await;
        let uri = format!("/categories/{b}");
        let both = ok(
            &app,
            "PATCH",
            &uri,
            Some(json!({"translations": [{"locale": "en", "name": "A", "description": "Text"}]})),
        )
        .await;
        let empty = json!({"meta_title": "", "meta_description": "", "canonical_url": "", "noindex": false});
        assert_eq!(
            both["translations"][0],
            json!({"locale": "en", "name": "A", "slug": "a", "description": "Text", "image_alt": "", "ai_label": "none", "seo": empty})
        );
        let old = both["version"].as_str().unwrap();
        ok(&app, "PATCH", &uri, Some(json!({"visible": false}))).await;
        let (status, _) =
            send(&app, "ada", "PATCH", &uri, old, Some(json!({"visible": true}))).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, _) = send(&app, "ada", "DELETE", &format!("/categories/{c}"), "1", None).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        refused(
            &app,
            "PATCH",
            &uri,
            Some(json!({"remove_locales": ["vi", "en"]})),
            (422, "validation_failed"),
        )
        .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn san_pham_trong_danh_muc_va_thuong_hieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let kitchen = category(&app, "Bếp", None).await;
        let pans = category(&app, "Chảo", Some(&kitchen)).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Bếp Mộc"}))).await);
        let mut body = pan();
        body["category_ids"] = json!([pans]);
        body["brand_id"] = json!(brand);
        let made = ok(&app, "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}", id(&made));
        // Lọc theo danh mục cha gồm sản phẩm của danh mục con.
        let (_, page) =
            send(&app, "ada", "GET", &format!("/products?category_id={kitchen}"), "*", None).await;
        assert_eq!(page["data"][0]["id"], made["id"]);
        for bad in [json!({"category_ids": [Uuid::now_v7()]}), json!({"brand_id": Uuid::now_v7()})]
        {
            refused(&app, "PATCH", &uri, Some(bad), (422, "validation_failed")).await;
        }
        let both = ok(&app, "PATCH", &uri, Some(json!({"category_ids": [kitchen, pans]}))).await;
        assert_eq!(both["category_ids"], json!([kitchen, pans]));
        ok(&app, "DELETE", &format!("/categories/{pans}"), None).await;
        assert_eq!(ok(&app, "GET", &uri, None).await["category_ids"], json!([kitchen]));
        // Thương hiệu còn sản phẩm thì không xoá được; sản phẩm trong thùng rác thì chỉ mất thương hiệu.
        let brand_uri = format!("/brands/{brand}");
        refused(&app, "DELETE", &brand_uri, None, (409, "catalog.brand_in_use")).await;
        ok(&app, "DELETE", &uri, None).await;
        ok(&app, "DELETE", &brand_uri, None).await;
        let restored = ok(&app, "POST", &format!("/trash{uri}/restore"), None).await;
        assert_eq!(restored["brand_id"], Value::Null);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thuong_hieu_tim_va_sap_theo_ten() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for name in ["Đại Đồng", "An Phước", "ánh Dương"] {
            ok(&app, "POST", "/brands", Some(json!({"name": name}))).await;
        }
        refused(
            &app,
            "POST",
            "/brands",
            Some(json!({"name": "An phuoc"})),
            (409, "catalog.brand_slug_taken"),
        )
        .await;
        let names = async |uri: &str| -> Vec<Value> {
            let (_, body) = send(&app, "bob", "GET", uri, "*", None).await;
            body["data"].as_array().unwrap().iter().map(|one| one["name"].clone()).collect()
        };
        assert_eq!(names("/brands").await, ["An Phước", "ánh Dương", "Đại Đồng"]);
        assert_eq!(names("/brands?q=DUONG").await, ["ánh Dương"]);
        let (_, page) = send(&app, "bob", "GET", "/brands?limit=1", "*", None).await;
        let cursor = page["pagination"]["next_cursor"].as_str().unwrap();
        assert_eq!(
            names(&format!("/brands?limit=5&cursor={cursor}")).await,
            ["ánh Dương", "Đại Đồng"]
        );
        // Đổi tên giữ slug.
        let first = id(&page["data"][0]);
        let renamed =
            ok(&app, "PATCH", &format!("/brands/{first}"), Some(json!({"name": "An Phước Mới"})))
                .await;
        assert_eq!(renamed["slug"], "an-phuoc");
    })
    .await
    .unwrap();
}
