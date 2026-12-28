//! Giá theo hạng hội viên là khuyến mại: hàng luật không cho khuyến mại (rượu; bia với người chưa đủ tuổi) thì người ở hạng nào cũng trả giá chung, kể cả khi nằm trong combo. Giỏ, đặt hàng và lệnh thử phải nói cùng một giá.

use autoxide_kernel::time::Duration;

use super::loyal_prices::{sets, shop};
use super::money::category;
use super::sets::set_of;
use super::*;

/// Hàng `sku` 100.000 đ trong danh mục thuộc nhóm luật `group`.
async fn ruled(store: &Store, sku: &str, group: &str) -> String {
    let shelf = category(store, sku).await;
    let uri = format!("/catalog/categories/{shelf}/rule-groups");
    ok(store, "boss", "PUT", &uri, Some(json!({"groups": [group]}))).await;
    store.goods_with(sku, 100_000, json!({"category_ids": [shelf]})).await.1
}

#[tokio::test]
async fn hang_cam_khong_co_gia_hang() {
    TestDatabase::run(async |test| {
        let (store, list, lan, _) = shop(test).await;
        let (wine, beer) =
            (ruled(&store, "VANG", "label-07").await, ruled(&store, "BIA", "beer").await);
        let cup = store.goods("COC", 100_000).await;
        let (_, merry) = set_of(&store, "BO-VANG", 100_000, &[&wine, &cup]).await;
        let (_, light) = set_of(&store, "BO-BIA", 100_000, &[&beer, &cup]).await;
        let all = [&wine, &beer, &cup, &merry, &light];
        store.clock().advance(Duration::from_mins(5));
        let items: Vec<Value> =
            all.iter().map(|one| json!({"variant_id": one, "amount_minor": 60_000})).collect();
        sets(&store, json!({"price_list_id": list, "tax_included": true, "items": items})).await;
        store.clock().advance(Duration::from_mins(5));
        drain(&store).await;
        let wanted: Vec<(&str, i64)> = all.iter().map(|one| (one.as_str(), 1)).collect();
        store.fills("lan", &wanted).await;
        // Nhân viên ghi tuổi của Lan: người lớn, rồi 17 tuổi.
        for (birth, expected) in [
            ("1990-01-01", [100_000, 60_000, 60_000, 100_000, 60_000]),
            ("2009-01-01", [100_000, 100_000, 60_000, 100_000, 100_000]),
        ] {
            let age = json!({"agreed": true, "birth_date": birth});
            let uri = format!("/customers/{lan}/membership");
            ok(&store, "host", "POST", &uri, Some(age)).await;
            let tried = store.tries(&wanted, json!({"customer_id": lan})).await;
            let found = |lines: &Value, field: &str| -> Vec<i64> {
                let lines = lines.as_array().unwrap();
                let line = |id: &&String| lines.iter().find(|one| one["variant_id"] == **id);
                all.iter().map(|id| minor(line(id).unwrap(), field)).collect()
            };
            assert_eq!(found(&tried["lines"], "amount_minor"), expected, "{birth} {tried}");
            let cart = ok(&store, "lan", "POST", "/orders/cart/view", Some(json!({}))).await;
            assert_eq!(found(&cart["lines"], "total_minor"), expected, "{birth} {cart}");
            let quote = store.quote("lan", None, json!({})).await;
            assert_eq!(minor(&quote, "goods_minor"), expected.iter().sum::<i64>());
        }
        // Đặt thật: đơn ghi đúng giá đã xem.
        let order = store.checks_out("lan", None, json!({})).await;
        let amounts = store.seen(&order).await["amounts"].clone();
        assert_eq!(minor(&amounts, "goods_minor"), 460_000);
    })
    .await
    .unwrap();
}

/// Bia với người đã biết là chưa đủ 18: không chương trình nào giảm, dù nhắm vào hạng của họ hay cho mọi người, và bia cũng không là quà. Chưa biết tuổi, hay đủ tuổi, thì vẫn giảm.
#[tokio::test]
async fn bia_khong_giam_cho_nguoi_chua_du_tuoi() {
    for (gift, tiered) in [(false, false), (false, true), (true, true)] {
        TestDatabase::run(async |test| {
            let (store, _, lan, _) = shop(test).await;
            let beer = ruled(&store, "BIA", "beer").await;
            let cup = store.goods("COC", 100_000).await;
            store.clock().advance(Duration::from_mins(5));
            drain(&store).await;
            let club = ok(&store, "host", "GET", "/customers/public/loyalty", None).await;
            let mut program = json!({"title": "Giảm"});
            if tiered {
                program["group_ids"] = json!([club["tiers"][0]["tier_id"]]);
            }
            if gift {
                program["benefit"] = json!({"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1});
                program["include"] = json!([{"kind": "variant", "id": cup}]);
                program["gifts"] = json!([{"kind": "variant", "id": beer}]);
            }
            store.runs(program).await;
            store.fills("lan", &[(&beer, 1), (&cup, 1)]).await;
            let wanted = [(beer.as_str(), 1), (cup.as_str(), 1)];
            // Quà nguyên một món 100.000 trên giỏ 200.000: `priced` chia đều phần giảm trong hạn mức của từng món.
            let cuts = if gift { [0, 50_000] } else { [10_000, 20_000] };
            for (birth, cut) in ["2009-01-01", "1990-01-01"].into_iter().zip(cuts) {
                let age = json!({"agreed": true, "birth_date": birth});
                let uri = format!("/customers/{lan}/membership");
                ok(&store, "host", "POST", &uri, Some(age)).await;
                let tried = store.tries(&wanted, json!({"customer_id": lan})).await;
                assert_eq!(minor(&tried, "discount_minor"), cut, "{birth} {tried}");
                let quote = store.quote("lan", None, json!({})).await;
                assert_eq!(minor(&quote, "discount_minor"), cut, "{birth} {quote}");
            }
            if !tiered {
                let tried = store.tries(&wanted, json!({})).await;
                assert_eq!(minor(&tried, "discount_minor"), 20_000, "không biết là ai");
            }
        })
        .await
        .unwrap();
    }
}
