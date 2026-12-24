//! Phân trang: không lặp, không sót khi giá bằng nhau và khi giá đổi giữa hai trang.

use super::*;

#[tokio::test]
async fn moi_mo_ban_truoc() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        // Tạo trước nhưng mở bán sau thì mới hơn.
        let late = ok(app, "POST", "/products", Some(sized("Mở sau", &[("m", 1)]))).await;
        on_sale(app, "ada", sized("Mở trước", &[("m", 1)])).await;
        world.go(at(9, 0));
        let uri = format!("/products/{}", id(&late));
        ok(app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let names = async |query: &str| -> Vec<String> {
            walk(app, query).await.into_iter().map(|(name, _)| name).collect()
        };
        for limit in ["", "&limit=1"] {
            assert_eq!(names(limit).await, ["Mở sau", "Mở trước"]);
            assert_eq!(names(&format!("&order=asc{limit}")).await, ["Mở trước", "Mở sau"]);
        }
        // Ngừng rồi bán lại không thành hàng mới.
        world.go(at(10, 0));
        let first = walk(app, "&order=asc&limit=1").await;
        assert_eq!(first[0].0, "Mở trước");
        let (_, page) = public(app, "/products?locale=vi&order=asc&limit=1").await;
        let old = format!("/products/{}", id(&page["data"][0]));
        ok(app, "POST", &format!("{old}/stop-selling"), None).await;
        ok(app, "POST", &format!("{old}/put-on-sale"), None).await;
        assert_eq!(names("").await, ["Mở sau", "Mở trước"]);
    })
    .await
    .unwrap();
}

/// Mười hàng cùng giá, và hàng nhiều cỡ khác giá khi đang lọc: đi hết bằng trang nhỏ vẫn đủ, mỗi hàng một lần.
#[tokio::test]
async fn bang_gia_va_nhieu_co() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        sizes(app, &["s", "m", "l", "xl"]).await;
        for number in 0..10 {
            let sizes = [("s", 100), ("m", 200), ("l", 200), ("xl", 300 + number)];
            on_sale(app, "ada", sized(&format!("Áo {number}"), &sizes)).await;
        }
        for (query, price) in [("", 100), ("&attributes=co:m,l,xl", 200), ("&price_min=101", 200)] {
            for order in ["asc", "desc"] {
                let found = walk(app, &format!("&sort=price&order={order}&limit=3{query}")).await;
                assert!(found.iter().all(|(_, one)| *one == price), "{found:?}");
                let mut names: Vec<_> = found.into_iter().map(|(name, _)| name).collect();
                names.sort();
                names.dedup();
                assert_eq!(names.len(), 10, "{query} {order}");
            }
        }
    })
    .await
    .unwrap();
}

/// Giá đổi giữa hai trang: trang sau theo giá mới. Hàng tụt xuống dưới chỗ đang xem thì không gặp, hàng vượt lên thì gặp lại; hàng không đổi giá
/// không lặp, không sót.
#[tokio::test]
async fn gia_doi_giua_hai_trang() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let mut made = Vec::new();
        for (name, amount) in [("Một", 100), ("Hai", 200), ("Ba", 300), ("Bốn", 400), ("Năm", 500)]
        {
            made.push(on_sale(app, "ada", sized(name, &[("m", amount)])).await);
        }
        world.change(price(&made[0], 450, json!({"starts_at": at(9, 0)}))).await;
        world.change(price(&made[3], 50, json!({"starts_at": at(9, 0)}))).await;
        let (_, first) = public(app, "/products?locale=vi&sort=price&limit=2").await;
        let names: Vec<_> = first["data"].as_array().unwrap().iter().map(shown).collect();
        assert_eq!(names, list(&[("Một", 100), ("Hai", 200)]));
        world.go(at(9, 0));
        let cursor = first["pagination"]["next_cursor"].as_str();
        let rest = walk_from(app, "&sort=price&limit=2", cursor).await;
        assert_eq!(rest, list(&[("Ba", 300), ("Một", 450), ("Năm", 500)]));
    })
    .await
    .unwrap();
}
