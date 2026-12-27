//! Hạn mức một nửa của người có bảng giá theo HẠNG (chảo 100.000 đ, giá hạng 60.000 đ) khi mọi người đang được giá tạm thời rẻ hơn cả giá hạng: Lan ở hạng Vàng không được giảm thêm hơn Minh, người không có hạng.

use autoxide_kernel::time::Duration;

use super::*;

/// Cửa hàng cho trả tới 100% bằng điểm; Lan ở hạng Vàng, Minh không, mỗi người 100.000 điểm. Trả (cửa hàng, bảng giá, Lan, Minh).
async fn shop(test: &TestDatabase) -> (Store, String, String, String) {
    let extra = ["customers.loyalty.adjust", "customers.loyalty.manage"];
    let host: Vec<_> = everything().into_iter().chain(extra).collect();
    let store =
        stock_up(people(builder(test)).user("host", 0x4057, &host).build().await.unwrap()).await;
    let list = json!({"name": "Vàng", "org_id": root(&store).as_uuid()});
    let list = id(&ok(&store, "boss", "POST", "/catalog/price-lists", Some(list)).await);
    let rules = json!({
        "starts_on": "2026-08-20", "name": "Hội", "terms": "x", "seller_name": "Cửa hàng Ví Dụ", "seller_address": "1 Đường Ví Dụ",
        "seller_phone": "0912 000 000", "area": "Toàn quốc", "earn_points": 1, "earn_per_minor": 10_000, "point_value_minor": 100, "max_redeem_percent": 100,
        "tiers": [{"name": "Vàng", "threshold": 900_000_000, "price_list_id": list}],
    });
    let made = ok(&store, "host", "POST", "/customers/loyalty/versions", Some(rules)).await;
    let gold = text(&made["tiers"][0]["tier_id"]);
    let mut ids = Vec::new();
    for who in ["lan", "minh"] {
        let me = id(&ok(&store, who, "PATCH", "/customers/me", Some(json!({"name": who}))).await);
        ok(&store, who, "POST", "/customers/me/membership", Some(json!({"agreed": true}))).await;
        let give = json!({"key": "k", "points": 100_000, "reason": "goodwill", "note": "x"});
        ok(&store, "host", "POST", &format!("/customers/{me}/points"), Some(give)).await;
        ids.push(me);
    }
    let give = json!({"tier_id": gold, "until": "2027-08-25", "note": "x"});
    ok(&store, "host", "PUT", &format!("/customers/{}/tier", ids[0]), Some(give)).await;
    let minh = ids.pop().unwrap();
    (store, list, ids.pop().unwrap(), minh)
}

async fn sets(store: &Store, change: Value) {
    ok(store, "boss", "POST", "/catalog/price-changes", Some(change)).await;
}

/// (tiền hàng, giảm, bớt bằng điểm, giá trước khuyến mại) của Lan, của Minh.
async fn both(store: &Store, pan: &str, lan: &str, minh: &str) -> [(i64, i64, i64, i64); 2] {
    let mut found = Vec::new();
    for (who, me) in [("lan", lan), ("minh", minh)] {
        store.fills(who, &[(pan, 1)]).await;
        let seen = store.quote(who, None, json!({"points": 100_000})).await;
        let tried = store.tries(&[(pan, 1)], json!({"customer_id": me})).await;
        found.push((
            minor(&seen, "goods_minor"),
            minor(&seen, "discount_minor"),
            minor(&seen["points"], "used_minor"),
            minor(&tried["lines"][0], "normal_minor"),
        ));
    }
    [found[0], found[1]]
}

/// Một đợt giảm, sổ giá có giá trước đợt.
#[tokio::test]
async fn mot_dot_giam() {
    TestDatabase::run(async |test| {
        let (store, list, lan, minh) = shop(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        sets(&store, json!({"price_list_id": list, "tax_included": true, "items": [{"variant_id": pan, "amount_minor": 60_000}]})).await;
        store.clock().advance(Duration::from_mins(5));
        sets(&store, json!({"ends_at": "2026-08-31T00:00:00Z", "items": [{"variant_id": pan, "amount_minor": 50_000}]})).await;
        store.clock().advance(Duration::from_mins(5));
        drain(&store).await;
        let [one, two] = both(&store, &pan, &lan, &minh).await;
        assert_eq!((one, two), ((50_000, 0, 0, 100_000), one));
    })
    .await
    .unwrap();
}

/// Hai đợt giảm nối tiếp cho mọi người: đợt sau rẻ hơn giá của hạng.
#[tokio::test]
async fn hai_dot_noi_tiep() {
    TestDatabase::run(async |test| {
        let (store, list, lan, minh) = shop(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        sets(&store, json!({"price_list_id": list, "tax_included": true, "items": [{"variant_id": pan, "amount_minor": 60_000}]})).await;
        store.clock().advance(Duration::from_mins(5));
        sets(&store, json!({"ends_at": "2026-08-21T00:00:00Z", "items": [{"variant_id": pan, "amount_minor": 58_000}]})).await;
        sets(&store, json!({"starts_at": "2026-08-21T00:00:00Z", "ends_at": "2026-08-31T00:00:00Z", "items": [{"variant_id": pan, "amount_minor": 50_000}]})).await;
        store.clock().set(at("2026-08-21T03:00:00Z"));
        drain(&store).await;
        let [one, two] = both(&store, &pan, &lan, &minh).await;
        assert_eq!((one, two), ((50_000, 0, 0, 100_000), one));
    })
    .await
    .unwrap();
}

/// Hàng mở bán khi đợt giảm đã chạy.
#[tokio::test]
async fn mo_ban_ngay_trong_dot() {
    TestDatabase::run(async |test| {
        let (store, list, lan, minh) = shop(test).await;
        let body = json!({"kind": "physical", "tax_category": "vat.standard_reducible", "translations": [{"locale": "vi", "name": "Chảo", "unit": "cái"}],
            "variants": [{"sku": "CHAO", "price": {"amount_minor": 100_000}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let pan = id(&made["variants"][0]);
        sets(&store, json!({"price_list_id": list, "tax_included": true, "items": [{"variant_id": pan, "amount_minor": 60_000}]})).await;
        sets(&store, json!({"ends_at": "2026-08-31T00:00:00Z", "items": [{"variant_id": pan, "amount_minor": 50_000}]})).await;
        store.clock().advance(Duration::from_mins(5));
        ok(&store, "boss", "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
        let stock = json!({"warehouse_id": store.house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": pan, "quantity": 1000}]});
        ok(&store, "boss", "POST", "/inventory/movements", Some(stock)).await;
        store.clock().advance(Duration::from_mins(5));
        drain(&store).await;
        let [one, two] = both(&store, &pan, &lan, &minh).await;
        assert_eq!((one, two), ((50_000, 0, 0, 100_000), one));
        // Đặt thật: người ở hạng trả như người thường.
        let points = one.2 / 100;
        let seen = store.quote("lan", None, json!({"points": points})).await;
        let mut ask = store.order("k1", minor(&seen, "total_minor"));
        ask["points"] = json!(points);
        let order = ok(&store, "lan", "POST", "/orders/checkout", Some(ask)).await["order"].clone();
        let line = &store.seen(&order).await["lines"][0];
        assert_eq!(minor(line, "total_minor"), 50_000);
    })
    .await
    .unwrap();
}

/// Quà tính theo giá thị trường (Thông tư 39/2025 Điều 3 khoản 3): cốc mọi người mua 90.000 đ vượt nửa giá chảo, nên không tặng hẳn được, kể cả cho người có giá hạng 50.000 đ. Cốc mà ai cũng đang mua 50.000 đ thì được.
#[tokio::test]
async fn qua_theo_gia_moi_nguoi() {
    for everyone in [false, true] {
        TestDatabase::run(async |test| {
            let (store, list, lan, minh) = shop(test).await;
            let (pan, cup) = (store.goods("CHAO", 100_000).await, store.goods("COC", 90_000).await);
            let items = json!([{"variant_id": cup, "amount_minor": 50_000}]);
            store.clock().advance(Duration::from_mins(5));
            sets(&store, match everyone {
                false => json!({"price_list_id": list, "tax_included": true, "items": items}),
                true => json!({"ends_at": "2026-08-31T00:00:00Z", "items": items}),
            })
            .await;
            store.clock().advance(Duration::from_mins(5));
            drain(&store).await;
            let benefit = json!({"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1});
            store.runs(json!({"title": "Mua chảo tặng cốc", "with_price_lists": true, "include": [{"kind": "variant", "id": pan}],
                "gifts": [{"kind": "variant", "id": cup}], "benefit": benefit})).await;
            let mut found = Vec::new();
            for (who, me) in [("lan", &lan), ("minh", &minh)] {
                let tried = store.tries(&[(&pan, 1), (&cup, 1)], json!({"customer_id": me})).await;
                let off = minor(&tried, "discount_minor");
                let order = store.buys(who, &[(&pan, 1), (&cup, 1)], json!({})).await;
                assert_eq!(minor(&store.seen(&order).await["amounts"], "discount_minor"), off);
                found.push((off, tried["steps"][0]["lowered_by"].clone()));
            }
            let expected = match everyone {
                // Không tặng hẳn được thì là giảm giá, mà giá hạng đã giảm 40.000 đ: Lan và Minh cùng trả 45.000 đ cho cốc.
                false => [(5_000, json!(["legal_cap"])), (45_000, json!(["legal_cap"]))],
                true => [(50_000, json!([])), (50_000, json!([]))],
            };
            assert_eq!(found, expected);
        })
        .await
        .unwrap();
    }
}

/// Món tặng là món rẻ nhất theo đúng thước của hạn mức. Giá hạng làm chảo rẻ hơn cốc, nhưng quà vẫn là cốc: chọn chảo thì vượt hạn mức, và người ở hạng lại trả nhiều hơn người thường.
#[tokio::test]
async fn chon_qua_theo_gia_moi_nguoi() {
    for (public, tier) in [(61_000, 58_000), (100_000, 50_000)] {
        TestDatabase::run(async |test| {
            let (store, list, lan, minh) = shop(test).await;
            let (pan, cup) = (store.goods("CHAO", public).await, store.goods("COC", 60_000).await);
            store.clock().advance(Duration::from_mins(5));
            let items = json!([{"variant_id": pan, "amount_minor": tier}]);
            sets(&store, json!({"price_list_id": list, "tax_included": true, "items": items}))
                .await;
            store.clock().advance(Duration::from_mins(5));
            drain(&store).await;
            let benefit =
                json!({"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1});
            store
                .runs(
                    json!({"title": "Mua 2 tặng 1", "with_price_lists": true, "benefit": benefit}),
                )
                .await;
            for (who, me, price) in [("lan", &lan, tier), ("minh", &minh, public)] {
                let tried = store.tries(&[(&pan, 1), (&cup, 2)], json!({"customer_id": me})).await;
                let order = store.buys(who, &[(&pan, 1), (&cup, 2)], json!({})).await;
                let amounts = store.seen(&order).await["amounts"].clone();
                let found = (minor(&amounts, "goods_minor"), minor(&amounts, "discount_minor"));
                assert_eq!(found, (price + 120_000, 60_000), "{who}");
                assert_eq!(minor(&tried, "discount_minor"), 60_000, "{who}");
            }
        })
        .await
        .unwrap();
    }
}

/// Hàng (giá lâu dài, giá hạng, đợt giảm chung), mỗi thứ một cái, với một chương trình mua X tặng / giảm Y. Trả số tiền giảm của Lan, của Minh.
async fn off_each(
    test: &TestDatabase,
    goods: &[(i64, Option<i64>, Option<i64>)],
    program: impl Fn(&[String]) -> Value,
) -> Vec<i64> {
    let (store, list, lan, minh) = shop(test).await;
    let mut ids = Vec::new();
    for (at, (public, _, _)) in goods.iter().enumerate() {
        ids.push(store.goods(&format!("H{at}"), *public).await);
    }
    store.clock().advance(Duration::from_mins(5));
    for (id, (_, tier, sale)) in ids.iter().zip(goods) {
        let items = |amount: i64| json!([{"variant_id": id, "amount_minor": amount}]);
        if let Some(tier) = tier {
            let own = json!({"price_list_id": list, "tax_included": true, "items": items(*tier)});
            sets(&store, own).await;
        }
        if let Some(sale) = sale {
            sets(&store, json!({"ends_at": "2026-08-31T00:00:00Z", "items": items(*sale)})).await;
        }
    }
    store.clock().advance(Duration::from_mins(5));
    drain(&store).await;
    store.runs(program(&ids)).await;
    let lines: Vec<(&str, i64)> = ids.iter().map(|id| (id.as_str(), 1)).collect();
    let mut found = Vec::new();
    for (who, me) in [("lan", &lan), ("minh", &minh)] {
        let tried = store.tries(&lines, json!({"customer_id": me})).await;
        let order = store.buys(who, &lines, json!({})).await;
        let off = minor(&store.seen(&order).await["amounts"], "discount_minor");
        assert_eq!(minor(&tried, "discount_minor"), off, "{who}");
        found.push(off);
    }
    found
}

/// "Món thứ hai giảm nửa giá" cũng chọn món rẻ nhất theo giá mọi người: món đang giảm chung mà rẻ nhất chỉ nhờ giá hạng thì gần như không còn chỗ giảm.
#[tokio::test]
async fn mon_thu_hai_giam_phan_tram() {
    TestDatabase::run(async |test| {
        let goods = [(200_000, Some(105_000), Some(110_000)), (106_000, None, None)];
        let off = off_each(test, &goods, |_| {
            let benefit =
                json!({"kind": "buy_get", "percent": "50", "buy_quantity": 1, "get_quantity": 1});
            json!({"title": "Món thứ hai nửa giá", "with_price_lists": true, "benefit": benefit})
        });
        assert_eq!(off.await, [53_000, 53_000]);
    })
    .await
    .unwrap();
}

/// Hai món quà cùng giá: giá hạng không làm món của Lan bị coi là đã giảm sẵn. Quà vượt hạn mức nên thành giảm giá: 60.000 đ còn 30.000 đ, và Lan đã được bớt 10.000 đ.
#[tokio::test]
async fn hai_mon_qua_cung_gia() {
    TestDatabase::run(async |test| {
        let goods =
            [(100_000, None, None), (60_000, Some(50_000), None), (120_000, None, Some(60_000))];
        let off = off_each(test, &goods, |ids| {
            let of = |ids: &[String]| -> Vec<Value> {
                ids.iter().map(|id| json!({"kind": "variant", "id": id})).collect()
            };
            let benefit = json!({"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1});
            json!({"title": "Tặng", "with_price_lists": true, "include": of(&ids[..1]), "gifts": of(&ids[1..]), "benefit": benefit})
        });
        assert_eq!(off.await, [20_000, 30_000]);
    })
    .await
    .unwrap();
}
