//! Phạm vi theo nút tổ chức: nhánh A không thấy, không sửa được gì của nhánh B; sản phẩm chỉ gắn danh mục / thương hiệu của nút mình
//! hay nút trên; website thấy nút mình và nút trên.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::root_of;
use autoxide_testkit::branch_leak_check;

use super::*;

const MARKER: &str = "chi-nhanh-a";

/// `north`: mọi quyền ở nhánh A; `south`: ở nhánh B; `ada`: cả khách; `reader`: đọc nhánh A, ghi riêng ở A1.
async fn world(test: &TestDatabase) -> (TestApp, Tree) {
    // Nút gốc biết sau khi có khách; tạm dùng ID rỗng.
    let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
    let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
    let mut ada = ALL.to_vec();
    ada.push("kernel.settings.manage");
    let app = TestApp::builder(test)
        .user("ada", ADA, &ada)
        .member("north", 1, tree.a, &grants)
        .member("south", 2, tree.b, &grants)
        .member("reader", 3, tree.a, &[("catalog.read", Scope::Subtree)])
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tree = tree.plant(&app, None).await;
    assert_eq!(tree.root, root_of(app.default_tenant().id()));
    (app, tree)
}

fn at(mut body: Value, org: OrgId) -> Value {
    body["org_id"] = json!(org.as_uuid());
    body
}

fn named(name: &str) -> Value {
    json!({"translations": [{"locale": "vi", "name": name}]})
}

#[tokio::test]
async fn nhanh_khac_khong_thay_khong_sua() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        // Không nêu nút: nút duy nhất họ được ghi.
        let product = on_sale(&app, "north", simple(MARKER, "A-1")).await;
        assert_eq!(product["org_id"], tree.a.to_string());
        let category = ok_as(&app, "north", "POST", "/categories", Some(named(MARKER))).await;
        let brand = ok_as(&app, "north", "POST", "/brands", Some(json!({"name": MARKER}))).await;
        let trashed = ok_as(&app, "north", "POST", "/products", Some(simple(MARKER, "A-2"))).await;
        ok_as(&app, "north", "DELETE", &format!("/products/{}", id(&trashed)), None).await;
        let rule = json!({"kind": "min_age", "years": 16, "reason": MARKER});
        let rule = ok_as(&app, "north", "POST", "/rules", Some(rule)).await;
        let paper = json!({"kind": "giay", "number": MARKER, "issuer": MARKER, "product_ids": [product["id"]]});
        let paper = ok_as(&app, "north", "POST", "/documents", Some(paper)).await;
        for value in [&product, &category, &brand, &trashed, &rule, &paper] {
            let leaks =
                branch_leak_check(&app, "south", MARKER, &[("id", id(value))]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
        }
        let uri = format!("/products/{}", id(&product));
        let variant = format!("{uri}/variants/{}", id(&product["variants"][0]));
        for (method, target, body) in [
            ("PATCH", uri.clone(), Some(json!({"tax_category": "x"}))),
            ("PUT", format!("{variant}/price"), Some(json!({"amount_minor": 1}))),
            ("PUT", format!("{uri}/images"), Some(json!({"file_ids": [Uuid::now_v7()]}))),
            ("POST", format!("{uri}/variants"), Some(json!({}))),
            ("POST", format!("{uri}/stop-selling"), None),
            ("POST", format!("/trash/products/{}/restore", id(&trashed)), None),
            ("PATCH", format!("/categories/{}", id(&category)), Some(json!({"visible": false}))),
            ("PUT", format!("{uri}/seo/vi"), Some(json!({}))),
            ("PUT", format!("{uri}/images/{}/alts", Uuid::now_v7()), Some(json!({"alts": {}}))),
            ("PUT", format!("/categories/{}/seo/vi", id(&category)), Some(json!({}))),
            ("PUT", format!("/categories/{}/image", id(&category)), Some(json!({"file_id": null}))),
            ("PUT", format!("/brands/{}/logo", id(&brand)), Some(json!({"file_id": null}))),
            ("DELETE", format!("/categories/{}", id(&category)), None),
            ("PUT", format!("/categories/{}/rule-groups", id(&category)), Some(json!({"groups": []}))),
            ("DELETE", format!("/rules/{}", id(&rule)), None),
            ("PATCH", format!("/documents/{}", id(&paper)), Some(json!({"note": "x"}))),
            ("POST", format!("/documents/{}/withdraw", id(&paper)), None),
            ("PUT", format!("{uri}/label-exemption"), Some(json!({"reason": null}))),
            ("DELETE", format!("/brands/{}", id(&brand)), None),
        ] {
            // Nhánh khác: như không có. Người đọc được mà không ghi được: 403.
            let (status, answer) = send(&app, "south", method, &target, "*", body.clone()).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "south {method} {target}: {answer}");
            let (status, answer) = send(&app, "reader", method, &target, "*", body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "reader {method} {target}: {answer}");
        }
        // Không tạo được ở nút ngoài phạm vi, kể cả nút gốc.
        for org in [tree.a, tree.root] {
            for (target, body) in [
                ("/products", simple("X", "X")),
                ("/categories", named("X")),
                ("/brands", json!({"name": "X"})),
            ] {
                let (status, _) =
                    send(&app, "south", "POST", target, "*", Some(at(body, org))).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{target}");
            }
        }
        assert_eq!(ok_as(&app, "north", "GET", &uri, None).await, product);
        // Danh sách của nhánh B rỗng; của cả khách lọc theo nút được.
        assert_eq!(ok_as(&app, "south", "GET", "/products", None).await, json!([]));
        assert_eq!(ok(&app, "GET", &format!("/products?org_id={}", tree.b), None).await, json!([]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_gan_thu_cua_nut_minh_hay_nut_tren() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let category = async |name: &str, org: OrgId| {
            id(&ok(&app, "POST", "/categories", Some(at(named(name), org))).await)
        };
        let brand = async |name: &str, org: OrgId| {
            id(&ok(&app, "POST", "/brands", Some(at(json!({"name": name}), org))).await)
        };
        let (shared, of_a, of_a1, of_b) = (
            category("Chung", tree.root).await,
            category("A", tree.a).await,
            category("A1", tree.a1).await,
            category("B", tree.b).await,
        );
        let (brand_shared, brand_b) =
            (brand("Hãng chung", tree.root).await, brand("Hãng B", tree.b).await);
        let mut body = simple("Áo", "AO");
        body["category_ids"] = json!([of_a, shared]);
        body["brand_id"] = json!(brand_shared);
        let made = ok_as(&app, "north", "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}", id(&made));
        for bad in [
            json!({"category_ids": [of_b]}),
            json!({"category_ids": [of_a, of_a1]}),
            json!({"brand_id": brand_b}),
        ] {
            // Kể cả người thấy cả khách: website của sản phẩm không thấy thứ đó.
            for who in ["north", "ada"] {
                let (status, answer) = send(&app, who, "PATCH", &uri, "*", Some(bad.clone())).await;
                assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{who} {bad}: {answer}");
            }
        }
        // Danh mục cha cũng vậy.
        for parent in [&of_b, &of_a1] {
            let mut under = at(named("Con"), tree.a);
            under["parent_id"] = json!(parent);
            refused(&app, "POST", "/categories", Some(under), (422, "validation_failed")).await;
            refused(
                &app,
                "POST",
                &format!("/categories/{of_a}/move"),
                Some(json!({"parent_id": parent})),
                (422, "validation_failed"),
            )
            .await;
        }
        ok(&app, "POST", &format!("/categories/{of_a}/move"), Some(json!({"parent_id": shared})))
            .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn website_thay_nut_minh_va_nut_tren() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let sites = json!({
            "a": {"org_id": tree.a.as_uuid(), "locales": ["vi"]},
            "a1": {"org_id": tree.a1.as_uuid(), "default_locale": "en"},
            "b": {"org_id": tree.b.as_uuid()},
        });
        let answer = app
            .put("/api/v1/kernel/settings/content.sites")
            .token("ada")
            .json(json!({"value": sites.to_string()}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        for (name, org) in
            [("Chung", tree.root), ("Của A", tree.a), ("Của A1", tree.a1), ("Của B", tree.b)]
        {
            let mut body = at(
                simple(name, name.split(' ').next_back().unwrap().replace("Chung", "C").as_str()),
                org,
            );
            body["translations"]
                .as_array_mut()
                .unwrap()
                .push(json!({"locale": "en", "name": format!("{name} en")}));
            on_sale(&app, "ada", body).await;
            ok(&app, "POST", "/categories", Some(at(named(name), org))).await;
        }
        // Danh sách website: chỉ của nút người gọi đọc được.
        let list = ok_as(&app, "south", "GET", "/addresses", None).await;
        let sites: Vec<&Value> =
            list["websites"].as_array().unwrap().iter().map(|one| &one["site"]).collect();
        assert_eq!(sites, ["b"]);
        let (status, _) =
            send(&app, "south", "POST", "/addresses/check", "*", Some(json!({"site": "a"}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        for (site, seen) in [
            ("a", vec!["Của A", "Chung"]),
            ("a1", vec!["Của A1", "Của A", "Chung"]),
            ("b", vec!["Của B", "Chung"]),
        ] {
            assert_eq!(
                public_names(&app, &format!("/products?locale=vi&site={site}")).await,
                seen,
                "{site}"
            );
            let mut categories =
                public_names(&app, &format!("/categories?locale=vi&site={site}")).await;
            categories.reverse();
            assert_eq!(categories, seen, "{site}");
        }
        assert_eq!(
            public_names(&app, "/products?locale=vi").await.len(),
            4,
            "không nêu website: cả khách"
        );
        for uri in [
            "/products/cua-b?locale=vi&site=a",
            "/categories/cua-b?locale=vi&site=a",
            "/products/cua-a1?locale=vi&site=a",
        ] {
            assert_eq!(public(&app, uri).await.0, StatusCode::NOT_FOUND, "{uri}");
        }
        // Ngôn ngữ website không phục vụ: 404; bản dịch và tiền tố ngôn ngữ theo website.
        assert_eq!(
            public(&app, "/products?locale=en&site=a").await.1["code"],
            "catalog.public_locale_not_found"
        );
        assert_eq!(
            public(&app, "/products/chung?locale=vi&site=a").await.1["data"]["translations"],
            json!([])
        );
        let (_, page) = public(&app, "/products/chung?locale=vi&site=a1").await;
        assert_eq!(
            (&page["data"]["href"], &page["data"]["translations"][0]["href"]),
            (&json!("/vi/san-pham/chung"), &json!("/san-pham/chung-en"))
        );
    })
    .await
    .unwrap();
}

/// Nhánh A1 dời từ A sang B: thương hiệu, thuộc tính, danh mục của A nay là của nhánh khác, nên website của A1 thôi hiện chúng ở mọi chỗ có
/// sản phẩm; hàng của A1 vẫn bán. Dời về thì hiện lại, không phải khai lại gì.
#[tokio::test]
async fn doi_nhanh_thi_website_thoi_hien_thu_cua_nhanh_cu() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let sites = json!({"a1": {"org_id": tree.a1.as_uuid()}}).to_string();
        let put = app.put("/api/v1/kernel/settings/content.sites").token("ada");
        assert!(put.json(json!({"value": sites})).send().await.unwrap().status_code().is_success());
        let brand = json!({"name": "Hãng của A", "org_id": tree.a.as_uuid()});
        let brand = ok(&app, "POST", "/brands", Some(brand)).await;
        let category = ok(&app, "POST", "/categories", Some(at(named("Mục của A"), tree.a))).await;
        let shared = json!({"kind": "text", "code": "chung", "names": {"vi": "Thuộc tính chung"}});
        ok(&app, "POST", "/attributes", Some(shared)).await;
        let own = json!({"kind": "text", "code": "rieng", "names": {"vi": "Thuộc tính của A"}});
        ok(&app, "POST", "/attributes", Some(at(own, tree.a))).await;
        let values =
            json!({"values": {"chung": {"vi": "Chữ chung"}, "rieng": {"vi": "Chữ của A"}}});
        let mut ids = Vec::new();
        for (name, sku) in [("Áo", "AO"), ("Quần", "QUAN")] {
            let mut body = at(simple(name, sku), tree.a1);
            body["brand_id"] = brand["id"].clone();
            body["category_ids"] = json!([category["id"]]);
            let made = on_sale(&app, "ada", body).await;
            let uri = format!("/products/{}", id(&made));
            ok(&app, "PATCH", &format!("{uri}/attributes"), Some(values.clone())).await;
            ids.push(made["id"].clone());
        }
        let similar = json!({"similar": [ids[1]]});
        ok(&app, "PUT", &format!("/products/{}/related", ids[0].as_str().unwrap()), Some(similar))
            .await;
        let mut set = at(named("Hè"), tree.a1);
        set["product_ids"] = json!(ids);
        ok(&app, "POST", "/collections", Some(set)).await;

        // Mỗi chỗ có sản phẩm, và chữ của A phải (hay không được) có ở đó.
        let places = [
            ("/products?locale=vi&site=a1", vec!["Hãng của A"]),
            ("/collections/he/products?locale=vi&site=a1", vec!["Hãng của A"]),
            ("/products/ao/related?locale=vi&site=a1", vec!["Hãng của A"]),
            (
                "/products/ao?locale=vi&site=a1",
                vec!["Hãng của A", "Mục của A", "Thuộc tính của A", "Chữ của A"],
            ),
            (
                "/resolve?path=/san-pham/ao&site=a1",
                vec!["Hãng của A", "Mục của A", "Thuộc tính của A", "Chữ của A"],
            ),
        ];
        let check = async |shown: bool| {
            for (uri, marks) in &places {
                let (status, body) = public(&app, uri).await;
                assert_eq!(status, StatusCode::OK, "{uri}: {body}");
                let body = body.to_string();
                assert!(body.contains("Quần") || body.contains("Chữ chung"), "{uri}: {body}");
                for mark in marks {
                    assert_eq!(body.contains(mark), shown, "{mark} ở {uri}: {body}");
                }
            }
        };
        let tenant = app.default_tenant();
        let to = async |parent: OrgId| {
            let all = autoxide_testkit::all_tenants(tenant.database());
            let write = all.begin_write().await.unwrap();
            OrgTree::move_subtree(&write, tenant.id(), tree.a1, parent, 8).await.unwrap();
            write.commit().await.unwrap();
        };
        let of_brand = format!("/products?locale=vi&site=a1&brand={}", id(&brand));
        check(true).await;
        assert_eq!(public_names(&app, &of_brand).await, ["Quần", "Áo"]);
        to(tree.b).await;
        check(false).await;
        assert_eq!(public_names(&app, &of_brand).await, Vec::<String>::new());
        to(tree.a).await;
        check(true).await;
    })
    .await
    .unwrap();
}
