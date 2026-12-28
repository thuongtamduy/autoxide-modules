//! Gợi ý khi gõ: có trần, đúng website, đúng giá.

use super::*;
use autoxide_kernel::db::Queries as _;

#[tokio::test]
async fn goi_y_co_tran() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for number in 0..10 {
            let brand = json!({"name": format!("Hãng Áo {number}")});
            let brand = ok(&app, "POST", "/brands", Some(brand)).await["id"].clone();
            let mut body = simple(&format!("Áo {number}"), &format!("AO{number}"));
            body["brand_id"] = brand;
            on_sale(&app, "ada", body).await;
        }
        let (products, brands) = suggested(&app, "áo", "").await;
        assert_eq!((products.len(), brands.len()), (8, 4));
        assert_eq!(products[0], "Áo 9", "mới trước");
        assert_eq!(brands[0], "Hãng Áo 0");
        // Một chữ, dấu câu: không tìm gì. Quá dài: 422.
        for q in ["a", "á ", "-"] {
            assert_eq!(suggested(&app, q, "").await, (vec![], vec![]), "{q}");
        }
        let long = format!("/product-suggestions?locale=vi&q={}", "a".repeat(101));
        assert_eq!(public(&app, &long).await.0.as_u16(), 422);
        assert_eq!(public(&app, "/product-suggestions?locale=vi").await.0.as_u16(), 422);
        let uri = "/api/v1/catalog/public/product-suggestions?locale=vi&q=ao";
        let answer = app.get(uri).send().await.unwrap();
        assert!(answer.header("cache-control").contains("public"));
        // Số câu truy vấn không theo số kết quả.
        let cost = async |q: &str| {
            let uri = format!("/api/v1/catalog/public/product-suggestions?locale=vi&q={q}");
            app.statements(app.get(&uri).send()).await.1.len()
        };
        let (one, many) = (cost("ao9").await, cost("ao").await);
        assert!(many <= one + 2, "{one} {many}");
    })
    .await
    .unwrap();
}

/// Hãng đang bán đứng sau rất nhiều hãng khớp chữ mà chưa bán gì (hơn một lô) vẫn ra.
#[tokio::test]
async fn hang_dang_ban_dung_sau_nhieu_hang_chua_ban() {
    TestDatabase::run(async |test| {
        use crate::entity::Brand;
        let app = app(test).await;
        let sold = json!({"name": "Hãng Zét"});
        let sold = ok(&app, "POST", "/brands", Some(sold)).await["id"].clone();
        let mut body = simple("Áo", "AO");
        body["brand_id"] = sold.clone();
        on_sale(&app, "ada", body).await;
        let tenant = app.default_tenant();
        let sold: uuid::Uuid = sold.as_str().unwrap().parse().unwrap();
        let read = tenant.db().read_latest();
        let first = read.find::<Brand>().filter(Brand::ID.eq(sold)).one().await.unwrap().unwrap();
        let rows = (0..230).map(|number| Brand {
            id: uuid::Uuid::now_v7(),
            // Tên trùng nhau từng nhóm: ranh giới của lô rơi giữa các tên bằng nhau.
            name: format!("Hãng A{}", number / 50),
            name_folded: format!("hang a{}", number / 50),
            slug: format!("hang-a-{number}"),
            ..first.clone()
        });
        let write = tenant.db().begin_write().await.unwrap();
        write.insert_many(rows.collect::<Vec<_>>()).exec().await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(suggested(&app, "hãng", "").await.1, ["Hãng Zét"]);
    })
    .await
    .unwrap();
}

/// Website của nhánh này không gợi ý, không tìm ra hàng, hãng, giá của nhánh kia.
#[tokio::test]
async fn khong_lo_nhanh_khac() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        for (name, unit) in
            [("Chung", world.tree.root), ("Của A", world.tree.a), ("Của B", world.tree.b)]
        {
            let brand = json!({"name": format!("Hãng {name}"), "org_id": unit.as_uuid()});
            let brand = ok(app, "POST", "/brands", Some(brand)).await["id"].clone();
            let mut body =
                simple(&format!("Hàng {name}"), &format!("SKU-{}", unit.as_uuid().simple()));
            body["org_id"] = json!(unit.as_uuid());
            body["brand_id"] = brand;
            on_sale(app, "ada", body).await;
        }
        for (site, others) in
            [("a", ["Của A", "Chung"]), ("a1", ["Của A", "Chung"]), ("b", ["Của B", "Chung"])]
        {
            let more = format!("&site={site}");
            let (mut products, mut brands) = suggested(app, "hang", &more).await;
            products.sort();
            brands.sort();
            let named = |kind: &str| {
                let mut names: Vec<String> =
                    others.iter().map(|one| format!("{kind} {one}")).collect();
                names.sort();
                names
            };
            assert_eq!((products, brands), (named("Hàng"), named("Hãng")), "{site}");
            for sort in ["newest", "price", "relevance"] {
                let uri = format!("/products?locale=vi&q=sku&sort={sort}{more}");
                let mut names = public_names(app, &uri).await;
                names.sort();
                assert_eq!(names, named("Hàng"), "{site} {sort}");
            }
        }
        assert_eq!(suggested(app, "hang cua b", "&site=a").await, (vec![], vec![]));
    })
    .await
    .unwrap();
}
