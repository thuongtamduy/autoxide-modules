//! Tìm kiếm chung (`GET /api/v1/kernel/find`): tìm được gì, và chỉ những dòng danh sách quản trị cho chính người đó thấy.

use std::collections::BTreeSet;

use autoxide_kernel::access::{Principal, Scope};
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::tenancy::{OrgId, root_of};
use uuid::Uuid;

use super::*;
use crate::entity::{Brand, Category, Product};
use crate::search::finder::key_of;
use crate::tests::ALL;

/// Kết quả của `who`: từng loại, từng (ID, tên, dòng phụ), khớp nhất trước. `more`: tham số thêm.
async fn asked(app: &TestApp, who: &str, q: &str, more: &str) -> Vec<(String, Value)> {
    let uri = format!("/api/v1/kernel/find?limit=20&q={}{more}", encoded(q));
    let answer = app.get(&uri).token(who).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
    let body: Value = answer.json();
    assert_eq!(body["data"]["incomplete"], json!([]), "{uri}: {body}");
    let mut found = Vec::new();
    for group in body["data"]["groups"].as_array().unwrap() {
        for item in group["items"].as_array().unwrap() {
            found.push((group["kind"].as_str().unwrap().to_owned(), item.clone()));
        }
    }
    found
}

/// Tên các dòng loại `kind` mà `ada` tìm ra.
async fn names(app: &TestApp, kind: &str, q: &str) -> Vec<String> {
    let all = asked(app, "ada", q, "").await.into_iter().filter(|(of, _)| of == kind);
    all.map(|(_, one)| one["title"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn hang_hoa_theo_ten_va_ma() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Bếp Mộc"}))).await);
        let mut body = simple("Chảo gang", "CG-26/DEN");
        body["brand_id"] = json!(brand);
        body["variants"][0]["barcode"] = json!("4006381333931");
        body["translations"] = json!([
            {"locale": "vi", "name": "Chảo gang", "summary": "Đúc nguyên khối", "description": "Bí mật"},
            {"locale": "en", "name": "Iron skillet"},
        ]);
        // Bản nháp: người của cửa hàng tìm được, như ở danh sách.
        let pan = ok(&app, "POST", "/products", Some(body)).await;
        for q in ["chảo gang", "GANG CHAO", "cha", "skillet", "CG-26/DEN", "cg26den", "cg 26", "4006381333931", "chao cg26"] {
            assert_eq!(names(&app, "catalog.product", q).await, ["Chảo gang"], "{q}");
        }
        // Không phải tên hay mã; giữa từ; không có từ nào.
        for q in ["nguyen khoi", "bi mat", "moc", "hao", "%%", "__", "..", "chao ao"] {
            assert_eq!(names(&app, "catalog.product", q).await, Vec::<String>::new(), "{q}");
        }
        // Chỉ tên và SKU, không giá, không gì khác.
        let one = asked(&app, "ada", "skillet", "").await;
        let shown = json!({"id": pan["id"], "title": "Chảo gang", "subtitle": "CG-26/DEN", "screen": null});
        assert_eq!(one, [("catalog.product".to_owned(), shown)]);

        // Sửa là tìm được ngay theo thứ mới, thứ cũ thì không; SKU của cỡ đã tắt vẫn ra (website thì không).
        let uri = format!("/products/{}", id(&pan));
        let variant = format!("{uri}/variants/{}", id(&pan["variants"][0]));
        ok(&app, "PATCH", &variant, Some(json!({"sku": "MOI-1", "barcode": null, "active": false}))).await;
        let renamed = json!({"translations": [{"locale": "vi", "name": "Nồi đất"}], "remove_locales": ["en"]});
        ok(&app, "PATCH", &uri, Some(renamed)).await;
        for (q, count) in [("moi1", 1), ("noi", 1), ("cg26", 0), ("4006381333931", 0), ("chao", 0), ("skillet", 0)] {
            assert_eq!(names(&app, "catalog.product", q).await.len(), count, "{q}");
        }

        // Trùng một từ thì hàng mới trước; SKU hiện ra là của cỡ có mã khớp.
        let mut sizes = crate::tests::pan();
        sizes["translations"] = json!([{"locale": "vi", "name": "Nồi nhiều cỡ"}]);
        let sizes = ok(&app, "POST", "/products", Some(sizes)).await;
        assert_eq!(names(&app, "catalog.product", "noi").await, ["Nồi nhiều cỡ", "Nồi đất"]);
        for variant in sizes["variants"].as_array().unwrap() {
            let sku = variant["sku"].as_str().unwrap();
            let found = asked(&app, "ada", &format!("noi {sku}"), "").await;
            assert_eq!(found[0].1["subtitle"], sku);
        }

        // Thùng rác không tìm ra; khôi phục thì ra lại.
        ok(&app, "DELETE", &uri, None).await;
        assert_eq!(names(&app, "catalog.product", "moi1").await, Vec::<String>::new());
        ok(&app, "POST", &format!("/trash{uri}/restore"), None).await;
        assert_eq!(names(&app, "catalog.product", "moi1").await, ["Nồi đất"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_muc_va_thuong_hieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"visible": false, "translations": [
            {"locale": "vi", "name": "Nhà bếp", "description": "Mô tả"}, {"locale": "en", "name": "Kitchen"}]});
        let category = ok(&app, "POST", "/categories", Some(body)).await;
        let brand = ok(&app, "POST", "/brands", Some(json!({"name": "Bếp Mộc"}))).await;
        // Danh mục ẩn cũng có, như ở danh sách; một danh mục hai ngôn ngữ chỉ ra một dòng.
        for q in ["bep nha", "KITCH"] {
            assert_eq!(names(&app, "catalog.category", q).await, ["Nhà bếp"], "{q}");
        }
        let both = asked(&app, "ada", "bếp", "").await;
        let row = |of: &Value, title: &str, slug: &str| json!({"id": of["id"], "title": title, "subtitle": slug, "screen": null});
        let mut expected = vec![
            ("catalog.category".to_owned(), row(&category, "Nhà bếp", "nha-bep")),
            ("catalog.brand".to_owned(), row(&brand, "Bếp Mộc", "bep-moc")),
        ];
        assert_eq!(both, expected);
        expected.remove(0);
        assert_eq!(asked(&app, "ada", "is:brand bếp", "").await, expected);
        assert_eq!(names(&app, "catalog.category", "mo ta").await, Vec::<String>::new());

        let uri = format!("/categories/{}", id(&category));
        // Sửa thứ khác thì khoá tìm giữ nguyên; đổi tên một ngôn ngữ, bỏ ngôn ngữ kia thì theo.
        ok(&app, "PATCH", &uri, Some(json!({"visible": true}))).await;
        assert_eq!(names(&app, "catalog.category", "kitchen").await, ["Nhà bếp"]);
        let renamed = json!({"translations": [{"locale": "vi", "name": "Phòng ăn"}], "remove_locales": ["en"]});
        ok(&app, "PATCH", &uri, Some(renamed)).await;
        ok(&app, "PATCH", &format!("/brands/{}", id(&brand)), Some(json!({"name": "Lò Đất"}))).await;
        for (kind, q, count) in [
            ("catalog.category", "phong an", 1),
            ("catalog.category", "kitchen", 0),
            ("catalog.category", "bep", 0),
            ("catalog.brand", "lo dat", 1),
            ("catalog.brand", "bep", 0),
        ] {
            assert_eq!(names(&app, kind, q).await.len(), count, "{kind} {q}");
        }
    })
    .await
    .unwrap();
}

/// Mỗi người chỉ tìm ra đúng những dòng danh sách trả cho họ, ở mọi cách chọn nút; người không có `catalog.read` không ra gì.
#[tokio::test]
async fn dung_pham_vi_cua_danh_sach() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
        let all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = TestApp::builder(test)
            .user("ada", crate::tests::ADA, &ALL)
            .member("north", 1, tree.a, &all)
            .member("south", 2, tree.b, &all)
            .member("store", 3, tree.a, &[("catalog.read", Scope::Unit)])
            .member("clerk", 4, tree.a, &[("catalog.write", Scope::Subtree)])
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        let units = [("goc", tree.root), ("a", tree.a), ("a1", tree.a1), ("b", tree.b)];
        for (name, org) in units {
            let org = json!(org.as_uuid());
            let text = json!([{"locale": "vi", "name": format!("Dấu {name}")}]);
            ok(
                &app,
                "POST",
                "/categories",
                Some(json!({"org_id": org, "visible": name != "a", "translations": text})),
            )
            .await;
            ok(
                &app,
                "POST",
                "/brands",
                Some(json!({"org_id": org, "name": format!("Dấu {name}")})),
            )
            .await;
            let mut body = simple(&format!("Dấu {name}"), &format!("S-{name}"));
            body["org_id"] = org.clone();
            ok(&app, "POST", "/products", Some(body.clone())).await;
            body["variants"][0]["sku"] = json!(format!("T-{name}"));
            let sold = on_sale(&app, "ada", body.clone()).await;
            ok(&app, "POST", &format!("/products/{}/stop-selling", id(&sold)), None).await;
            body["variants"][0]["sku"] = json!(format!("R-{name}"));
            let trashed = ok(&app, "POST", "/products", Some(body)).await;
            ok(&app, "DELETE", &format!("/products/{}", id(&trashed)), None).await;
        }
        let ids = |rows: &Value| -> BTreeSet<String> {
            rows.as_array().unwrap().iter().map(id).collect()
        };
        for (who, seen) in [("ada", 4), ("north", 2), ("south", 1), ("store", 1)] {
            let found = asked(&app, who, "dau", "").await;
            for (kind, path, each) in [
                ("catalog.product", "/products", 2),
                ("catalog.category", "/categories", 1),
                ("catalog.brand", "/brands", 1),
            ] {
                let listed =
                    ids(&ok_as(&app, who, "GET", &format!("{path}?limit=100"), None).await);
                let of = found.iter().filter(|(of, _)| of == kind).map(|(_, one)| id(one));
                assert_eq!(of.collect::<BTreeSet<_>>(), listed, "{who} {kind}");
                assert_eq!(listed.len(), seen * each, "{who} {kind}");
            }
        }
        // Chọn nút chỉ thu hẹp thêm: `(người, nút, scope, số nút thấy)`.
        for (who, org, scope, seen) in [
            ("ada", tree.a, "subtree", 2),
            ("ada", tree.a, "unit", 1),
            ("ada", tree.root, "unit", 1),
            ("ada", tree.root, "subtree", 4),
            ("north", tree.a1, "subtree", 1),
            ("north", tree.b, "subtree", 0),
            // Không có quyền ở chính nút đang chọn thì không ra gì, kể cả phần nằm trong nhánh mình (luật của core).
            ("north", tree.root, "subtree", 0),
            ("north", tree.root, "unit", 0),
            ("south", tree.a, "unit", 0),
        ] {
            let more = format!("&org_id={}&scope={scope}", org.as_uuid());
            assert_eq!(asked(&app, who, "dau", &more).await.len(), seen * 4, "{who} {org} {scope}");
        }
        assert_eq!(asked(&app, "clerk", "dau", "").await, []);
        assert_eq!(asked(&app, "south", "S-a1", "").await, []);
    })
    .await
    .unwrap();
}

/// Danh mục dùng chung được chép khi tách; mỗi bên thêm tên ở một ngôn ngữ. Gộp về thì danh mục có cả ba tên, và tìm ra theo tên nào cũng được.
#[tokio::test]
async fn gop_ve_thi_tim_ra_ten_cua_ca_hai_ben() {
    TestDatabase::run(async |test| {
        let boss = || {
            let all = ALL.into_iter().chain(["kernel.settings.manage"]);
            Principal::new(Uuid::from_u128(crate::tests::ADA), all.map(str::to_owned))
        };
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .setting("APP_CATALOG_LOCALES", "vi,en,ja")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned(root_of(acme.id())).plant(&app, Some("acme")).await;
        let shared = json!({"org_id": tree.root.as_uuid(), "translations": [{"locale": "vi", "name": "Bếp"}]});
        let shared = id(&ok(&app, "POST", "/categories", Some(shared)).await);
        let mut body = simple("Chảo", "CHAO");
        body["org_id"] = json!(tree.a.as_uuid());
        body["category_ids"] = json!([shared]);
        ok(&app, "POST", "/products", Some(body)).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        settle(&app).await;
        let uri = format!("/categories/{shared}");
        let named = |locale: &str, name: &str| Some(json!({"translations": [{"locale": locale, "name": name}]}));
        ok_as(&app, "north", "PATCH", &uri, named("en", "Kitchen")).await;
        ok(&app, "PATCH", &uri, named("ja", "Daidokoro")).await;
        assert_eq!(asked(&app, "north", "kitchen", "").await.len(), 1);
        assert_eq!(asked(&app, "ada", "kitchen", "").await, []);
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        settle(&app).await;
        assert_eq!(ok(&app, "GET", &uri, None).await["translations"].as_array().unwrap().len(), 3);
        for q in ["bep", "kitchen", "daidokoro"] {
            assert_eq!(names(&app, "catalog.category", q).await, ["Bếp"], "{q}");
        }
        assert_eq!(names(&app, "catalog.product", "chao").await, ["Chảo"]);
    })
    .await
    .unwrap();
}

/// Cửa hàng đủ lớn (core chỉ đi chỉ mục tìm từ 1.000 dòng): chữ hiếm thì SQLite tìm bằng chỉ mục của `search_key`, ở cả ba nguồn.
#[tokio::test]
async fn cua_hang_lon_thi_dung_chi_muc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let text = json!([{"locale": "vi", "name": "Kim cương"}]);
        ok(&app, "POST", "/products", Some(simple("Kim cương", "KC"))).await;
        ok(&app, "POST", "/categories", Some(json!({"translations": text}))).await;
        ok(&app, "POST", "/brands", Some(json!({"name": "Kim cương"}))).await;
        let tenant = app.default_tenant();
        let read = tenant.db().read_latest();
        let product = read.find::<Product>().one().await.unwrap().unwrap();
        let category = read.find::<Category>().one().await.unwrap().unwrap();
        let brand = read.find::<Brand>().one().await.unwrap().unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        let tenant_id = TenantKey::new(tenant.id());
        let some = || {
            (0..1_500)
                .map(|number| (Uuid::now_v7(), key_of([format!("Đá thường {number}").as_str()])))
        };
        let rows =
            some().map(|(id, search_key)| Product { id, tenant_id, search_key, ..product.clone() });
        write.insert_many(rows).exec().await.unwrap();
        let rows = some().map(|(id, search_key)| Category {
            id,
            tenant_id,
            search_key,
            ..category.clone()
        });
        write.insert_many(rows).exec().await.unwrap();
        let rows = some().map(|(id, search_key)| Brand {
            id,
            tenant_id,
            search_key,
            slug: id.to_string(),
            ..brand.clone()
        });
        write.insert_many(rows).exec().await.unwrap();
        write.commit().await.unwrap();
        let (found, statements) = app.statements(asked(&app, "ada", "kim cuong", "")).await;
        assert_eq!(found.len(), 3, "{found:?}");
        if test.backend() == DatabaseBackend::Sqlite {
            for table in ["catalog_product", "catalog_category", "catalog_brand"] {
                let index = format!("{table}_search_key_text");
                assert!(
                    statements.iter().any(|one| one.contains(&index) && one.contains("MATCH")),
                    "{table}: {statements:#?}"
                );
            }
        }
    })
    .await
    .unwrap();
}
