//! Giá để sắp và lọc là giá đang hiện: giá hẹn giờ, giá cửa hàng, giá gần nút nhất.

use autoxide_kernel::time::Duration;

use super::*;

const TICK: Duration = Duration::from_micros(1);

/// Tới giờ thì thứ tự, bộ lọc và con số cùng đổi, đúng tới micro giây, không job nào chạy và không lệnh ghi nào.
#[tokio::test]
async fn gia_hen_gio_doi_thu_tu_dung_gio() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        for (name, amount) in [("Một", 100_000), ("Hai", 200_000), ("Ba", 300_000)] {
            on_sale(app, "ada", sized(name, &[("m", amount)])).await;
        }
        let (_, all) = public(app, "/products?locale=vi&sort=price&order=desc").await;
        let three = ok(app, "GET", &format!("/products/{}", id(&all["data"][0])), None).await;
        world.change(price(&three, 50_000, between(at(9, 0), at(10, 0)))).await;
        world.change(price(&three, 150_000, json!({"starts_at": at(11, 0)}))).await;
        let usual = list(&[("Một", 100_000), ("Hai", 200_000), ("Ba", 300_000)]);
        let sale = list(&[("Ba", 50_000), ("Một", 100_000), ("Hai", 200_000)]);
        let later = list(&[("Một", 100_000), ("Ba", 150_000), ("Hai", 200_000)]);
        for (now, expected) in [
            (at(8, 0), &usual),
            (at(9, 0) - TICK, &usual),
            (at(9, 0), &sale),
            (at(10, 0) - TICK, &sale),
            (at(10, 0), &usual),
            (at(11, 0), &later),
        ] {
            world.go(now);
            assert_eq!(&walk(app, "&sort=price").await, expected, "{now}");
            let mut reversed = expected.clone();
            reversed.reverse();
            assert_eq!(walk(app, "&sort=price&order=desc").await, reversed, "{now}");
            let cheap: Vec<_> =
                expected.iter().filter(|(_, price)| *price <= 100_000).cloned().collect();
            assert_eq!(walk(app, "&sort=price&price_max=100000").await, cheap, "{now}");
        }
        // Job ghi sổ chạy sau: không đổi gì.
        world.work().await;
        assert_eq!(walk(app, "&sort=price").await, later);
        // Dừng, đổi giá tay: thấy ngay.
        world.change(price(&three, 90_000, json!({}))).await;
        assert_eq!(walk(app, "&sort=price").await[0], ("Ba".to_owned(), 90_000));
    })
    .await
    .unwrap();
}

/// Mỗi website sắp theo giá của nó: cửa hàng, chi nhánh, rồi giá chung. Dừng giá riêng thì về giá nút trên.
#[tokio::test]
async fn moi_website_mot_thu_tu() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let one = on_sale(app, "ada", sized("Một", &[("m", 100_000)])).await;
        let two = on_sale(app, "ada", sized("Hai", &[("m", 200_000)])).await;
        let at_a = json!({"org_id": tree.a.as_uuid()});
        let at_a1 =
            json!({"org_id": tree.a1.as_uuid(), "starts_at": at(9, 0), "ends_at": at(10, 0)});
        world.change(price(&two, 80_000, at_a)).await;
        let own = world.change(price(&two, 300_000, at_a1)).await;
        let usual = list(&[("Một", 100_000), ("Hai", 200_000)]);
        let branch = list(&[("Hai", 80_000), ("Một", 100_000)]);
        let store = list(&[("Một", 100_000), ("Hai", 300_000)]);
        for (hour, expected) in [(8, &branch), (9, &store), (10, &branch)] {
            world.go(at(hour, 0));
            assert_eq!(&walk(app, "&sort=price&site=a1").await, expected, "{hour}");
            assert_eq!(walk(app, "&sort=price&site=a").await, branch);
            assert_eq!(walk(app, "&sort=price&site=b").await, usual);
            assert_eq!(walk(app, "&sort=price").await, usual);
            // Lọc theo giá cũng theo giá của website đó.
            let low = walk(app, "&price_max=90000&site=a1").await;
            assert_eq!(low, if hour == 9 { list(&[]) } else { list(&[("Hai", 80_000)]) });
            assert_eq!(walk(app, "&price_max=90000&site=b").await, list(&[]));
            let _ = &one;
        }
        world.work().await;
        assert_eq!(walk(app, "&sort=price&site=a1").await, branch);
        let plans = ok(app, "GET", "/price-plans?state=active", None).await;
        let ids = json!({"ids": [plans[0]["id"]]});
        ok(app, "POST", "/price-plans/stop", Some(ids)).await;
        assert_eq!(walk(app, "&sort=price&site=a1").await, usual, "{own}");
        assert_eq!(walk(app, "&sort=price&site=a").await, usual);
    })
    .await
    .unwrap();
}

/// Ngừng bán, tắt biến thể rẻ nhất, bỏ giá: danh sách sắp theo giá theo ngay. Giá VND chưa gồm thuế và giá tiền tệ khác không lọt vào.
#[tokio::test]
async fn theo_kip_moi_lenh_sua() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let shirt = on_sale(app, "ada", sized("Áo", &[("s", 50_000), ("m", 70_000)])).await;
        on_sale(app, "ada", sized("Mũ", &[("m", 60_000)])).await;
        ok(app, "POST", "/products", Some(sized("Nháp", &[("m", 1_000)]))).await;
        assert_eq!(walk(app, "&sort=price").await, list(&[("Áo", 50_000), ("Mũ", 60_000)]));
        let uri = format!("/products/{}", id(&shirt));
        let variants = shirt["variants"].as_array().unwrap();
        let small = variants.iter().find(|one| one["options"]["co"] == "s").unwrap();
        let small = format!("{uri}/variants/{}", id(small));
        let dollar = json!({"currency": "USD", "amount_minor": 1});
        ok(app, "PUT", &format!("{small}/price"), Some(dollar)).await;
        assert_eq!(walk(app, "&sort=price").await, list(&[("Áo", 50_000), ("Mũ", 60_000)]));
        ok(app, "PATCH", &small, Some(json!({"active": false}))).await;
        assert_eq!(walk(app, "&sort=price").await, list(&[("Mũ", 60_000), ("Áo", 70_000)]));
        ok(app, "POST", &format!("{uri}/stop-selling"), None).await;
        assert_eq!(walk(app, "&sort=price").await, list(&[("Mũ", 60_000)]));
        assert_eq!(walk(app, "&price_min=0").await, list(&[("Mũ", 60_000)]));
        ok(app, "POST", &format!("{uri}/put-on-sale"), None).await;
        assert_eq!(walk(app, "&sort=price").await, list(&[("Mũ", 60_000), ("Áo", 70_000)]));
    })
    .await
    .unwrap();
}

/// CDN không giữ danh sách sắp theo giá quá lúc một giá bất kỳ đổi, kể cả giá của hàng không nằm trên trang.
#[tokio::test]
async fn cache_khong_qua_lan_doi_gia() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        on_sale(app, "ada", sized("Rẻ", &[("m", 10_000)])).await;
        let dear = on_sale(app, "ada", sized("Đắt", &[("m", 90_000)])).await;
        world.change(price(&dear, 5_000, between(at(9, 0), at(10, 0)))).await;
        world.go(at(9, 0) - Duration::from_secs(7));
        let age = async |query: &str| {
            let uri = format!("/api/v1/catalog/public/products?locale=vi&limit=1{query}");
            app.get(&uri).send().await.unwrap().header("cache-control").to_owned()
        };
        assert!(age("&sort=price").await.contains("s-maxage=7"), "{}", age("&sort=price").await);
        assert!(age("&order=asc&price_max=50000").await.contains("s-maxage=7"));
        let uri = "/api/v1/catalog/public/product-filters?locale=vi";
        let filters = app.get(uri).send().await.unwrap();
        assert!(filters.header("cache-control").contains("s-maxage=7"));
        // Giá của B đổi trong 7 giây nữa: hạn cache của A không nói ra điều đó, của B thì có.
        world.go(at(12, 0) - Duration::from_secs(7));
        let there = json!({"org_id": world.tree.b.as_uuid(), "starts_at": at(12, 0)});
        world.change(price(&dear, 1_000, there)).await;
        assert!(!age("&sort=price&site=a").await.contains("s-maxage=7"));
        assert!(age("&sort=price&site=b").await.contains("s-maxage=7"));
        // Website cả khách bán theo giá ở nút của hàng, nên giá của B cũng không đổi gì ở đây; giá của nút gốc thì có.
        assert!(!age("&sort=price").await.contains("s-maxage=7"));
        world.change(price(&dear, 2_000, json!({"starts_at": at(12, 0)}))).await;
        assert!(age("&sort=price").await.contains("s-maxage=7"));
    })
    .await
    .unwrap();
}
