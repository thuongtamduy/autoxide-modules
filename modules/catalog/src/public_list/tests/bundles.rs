//! Combo: cỡ thiếu hàng thì không tính vào giá "từ", dù combo không bị ghi lại lúc món trong nó ngừng bán.

use super::*;

#[tokio::test]
async fn combo_thieu_mon() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let cheap = on_sale(app, "ada", sized("Mũ", &[("m", 40)])).await;
        let dear = on_sale(app, "ada", sized("Áo", &[("m", 90)])).await;
        let mut body = sized("Bộ", &[("s", 50), ("l", 80)]);
        body["kind"] = json!("bundle");
        let set = ok(app, "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}", id(&set));
        for (size, part) in [("s", &cheap), ("l", &dear)] {
            let all = set["variants"].as_array().unwrap();
            let one = all.iter().find(|one| one["options"]["co"] == size).unwrap();
            let parts = json!({"components": [{"variant_id": variant(part), "quantity": 1}]});
            ok(app, "PUT", &format!("{uri}/variants/{}/components", id(one)), Some(parts)).await;
        }
        ok(app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let full = list(&[("Mũ", 40), ("Bộ", 50), ("Áo", 90)]);
        assert_eq!(walk(app, "&sort=price").await, full);
        assert_eq!(walk(app, "&sort=price&limit=1").await, full);
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&cheap)), None).await;
        let left = list(&[("Bộ", 80), ("Áo", 90)]);
        for query in ["&sort=price", "&sort=price&limit=1", "&sort=price&price_min=0"] {
            assert_eq!(walk(app, query).await, left, "{query}");
        }
        assert_eq!(walk(app, "&price_max=60").await, list(&[]));
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&dear)), None).await;
        assert_eq!(walk(app, "&sort=price").await, list(&[]));
    })
    .await
    .unwrap();
}
