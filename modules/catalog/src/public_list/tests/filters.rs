//! Khoảng giá ghép với thuộc tính: cùng một biến thể phải đạt cả hai, con số hiện ra là của biến thể đó, và bộ đếm đếm đúng danh sách.

use super::*;
use crate::tests::problems;

#[tokio::test]
async fn cung_mot_bien_the() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        sizes(app, &["s", "l"]).await;
        on_sale(app, "ada", sized("Áo", &[("s", 100), ("l", 500)])).await;
        on_sale(app, "ada", sized("Quần", &[("s", 400), ("l", 300)])).await;
        on_sale(app, "ada", sized("Mũ", &[("s", 200)])).await;
        for (query, expected) in [
            ("", list(&[("Áo", 100), ("Mũ", 200), ("Quần", 300)])),
            // Cỡ L của áo giá 500: nó đứng ở 500, hiện 500.
            ("&attributes=co:l", list(&[("Quần", 300), ("Áo", 500)])),
            ("&attributes=co:s", list(&[("Áo", 100), ("Mũ", 200), ("Quần", 400)])),
            ("&attributes=co:l&price_max=400", list(&[("Quần", 300)])),
            ("&attributes=co:s,l&price_min=350", list(&[("Quần", 400), ("Áo", 500)])),
            ("&price_min=150&price_max=450", list(&[("Mũ", 200), ("Quần", 300)])),
            ("&price_min=501", list(&[])),
            ("&price_min=500&price_max=500", list(&[("Áo", 500)])),
        ] {
            for limit in [1, 2, 50] {
                let sorted = format!("&sort=price&limit={limit}{query}");
                assert_eq!(walk(app, &sorted).await, expected, "{sorted}");
                let mut reversed = expected.clone();
                reversed.reverse();
                assert_eq!(
                    walk(app, &format!("{sorted}&order=desc")).await,
                    reversed,
                    "{sorted} desc"
                );
            }
            // Sắp cách khác: cùng tập, cùng con số. Bộ đếm: cùng số sản phẩm.
            let mut newest = walk(app, query).await;
            newest.sort_by_key(|(_, price)| *price);
            assert_eq!(newest, expected, "{query}");
            let (_, filters) = public(app, &format!("/product-filters?locale=vi{query}")).await;
            assert_eq!(filters["data"]["total"], json!(expected.len()), "{query}");
        }
        // Mỗi con số của bộ đếm là số hàng có thật khi chọn thêm nó; hai đầu của thanh kéo giá không theo khoảng giá đang lọc.
        let (_, filters) = public(app, "/product-filters?locale=vi&price_max=350").await;
        let values = filters["data"]["attributes"][0]["values"].as_array().unwrap();
        for value in values {
            let code = value["code"].as_str().unwrap();
            let found = walk(app, &format!("&price_max=350&attributes=co:{code}")).await;
            assert_eq!(value["count"], json!(found.len()), "{code}");
        }
        assert_eq!(
            filters["data"]["price"],
            json!({"currency": "VND", "min_minor": 100, "max_minor": 500})
        );
        let (_, filters) = public(app, "/product-filters?locale=vi&attributes=co:l").await;
        assert_eq!(
            filters["data"]["price"],
            json!({"currency": "VND", "min_minor": 300, "max_minor": 500})
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dau_vao_sai() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        for number in 1..4 {
            on_sale(app, "ada", sized(&format!("Áo {number}"), &[("m", number)])).await;
        }
        let (_, page) = public(app, "/products?locale=vi&sort=price&limit=1").await;
        let cursor = page["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        for (query, expected) in [
            ("sort=name".to_owned(), "sort:invalid"),
            ("sort=relevance".to_owned(), "sort:not_allowed"),
            ("price_min=-1".to_owned(), "price_min:range"),
            ("price_max=9999999999999999".to_owned(), "price_max:range"),
            ("price_min=5&price_max=4".to_owned(), "price_max:too_low"),
            ("price_min=5&count=true".to_owned(), "count:not_allowed"),
            // Con trỏ của thứ tự khác, chiều khác, hay sửa tay.
            (format!("cursor={cursor}"), "cursor:invalid"),
            (format!("sort=price&order=desc&cursor={cursor}"), "cursor:invalid"),
            (format!("sort=price&cursor={cursor}0"), "cursor:invalid"),
            ("sort=newest&cursor=newest.desc.9223372036854775807.00000000000000000000000000000000".to_owned(), "cursor:invalid"),
        ] {
            let (status, body) = public(app, &format!("/products?locale=vi&{query}")).await;
            assert_eq!(status.as_u16(), 422, "{query}: {body}");
            assert_eq!(problems(&body), [expected], "{query}");
        }
        let (_, body) = public(app, "/products?locale=vi&sort=price&count=true&limit=1").await;
        assert_eq!(body["pagination"]["total"], 3);
    })
    .await
    .unwrap();
}
