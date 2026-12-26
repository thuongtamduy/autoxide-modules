//! Đơn ngẫu nhiên đi trọn đường từ đặt tới trả hết hàng, qua mốc đổi mức thuế: mọi số khớp từng đồng.

use super::totals::Dice;
use super::*;

/// Combo ba mức thuế, giá sỉ chưa thuế, giảm nhiều lần, phí giao, chốt thuế qua năm mới, trả hàng nhiều đợt tới hết: không lệch đồng nào ở bất kỳ bước nào.
#[tokio::test]
async fn don_ngau_nhien_tu_dat_toi_tra_het() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 33_333, 9_000).await;
        let b = store.taxed_goods("B", 54_001, Some("vat.standard"), 9_000).await;
        let c = store.taxed_goods("C", 7_777, Some("vat.not_subject"), 9_000).await;
        let d = store.taxed_goods("D", 11_111, None, 9_000).await;
        let body = json!({"kind": "bundle", "tax_category": "vat.standard", "translations": [{"locale": "vi", "name": "Bộ"}],
            "variants": [{"sku": "BO", "price": {"amount_minor": 120_007}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let set = id(&made["variants"][0]);
        let inside = json!({"components": [{"variant_id": a, "quantity": 1}, {"variant_id": b, "quantity": 2}, {"variant_id": c, "quantity": 3}]});
        let uri = format!("/catalog/products/{}", id(&made));
        ok(&store, "boss", "PUT", &format!("{uri}/variants/{set}/components"), Some(inside)).await;
        ok(&store, "boss", "POST", &format!("{uri}/put-on-sale"), None).await;
        // `lan` là khách sỉ, giá chưa thuế; giá của B sát giá niêm yết để chạm trần.
        let at_root = root(&store).as_uuid();
        let list = json!({"name": "Sỉ", "org_id": at_root});
        let list = ok(&store, "boss", "POST", "/catalog/price-lists", Some(list)).await;
        let price = json!({"price_list_id": list["id"], "tax_included": false, "items": [
            {"variant_id": a, "amount_minor": 27_777}, {"variant_id": b, "amount_minor": 49_092}, {"variant_id": set, "amount_minor": 100_003}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(price)).await;
        let group = json!({"name": "Sỉ", "price_list_id": list["id"], "org_id": at_root});
        let group = ok(&store, "boss", "POST", "/customers/groups", Some(group)).await;
        let me = json!({"name": "Lan Example", "email": "lan@example.com", "phone": "0912345678"});
        let me = ok(&store, "lan", "PATCH", "/customers/me", Some(me)).await;
        let uri = format!("/customers/groups/{}/members", id(&group));
        ok(&store, "boss", "POST", &uri, Some(json!({"add": [me["id"]]}))).await;

        let public = |variant: &str| match variant {
            one if one == a => 33_333,
            one if one == b => 54_001,
            one if one == c => 7_777,
            one if one == d => 11_111,
            _ => 120_007,
        };
        store.clock().set(at("2026-12-31T10:00:00Z"));
        let mut dice = Dice(20_261_226);
        let mut orders = Vec::new();
        for round in 0..14 {
            let mut lines: Vec<(&str, i64)> = Vec::new();
            for variant in [&a, &b, &c, &d, &set] {
                if dice.roll(3) > 0 || (lines.is_empty() && variant == &set) {
                    lines.push((variant, 1 + dice.roll(7)));
                }
            }
            let order = match round % 2 {
                0 => store.buys("lan", &lines, json!({})).await,
                _ => store.guest_buys(&lines, json!({})).await.0,
            };
            for line in order["lines"].as_array().unwrap() {
                let most = public(line["variant_id"].as_str().unwrap()) * minor(line, "quantity");
                assert!(minor(line, "total_minor") <= most, "cao hơn giá niêm yết: {line}");
            }
            let uri = format!("/orders/{}/lower-price", id(&order));
            let mut total = minor(&order["amounts"], "total_minor");
            for _ in 0..dice.roll(4) {
                let less = match dice.roll(3) {
                    0 => json!({"discount": {"percent": format!("{}.{}", dice.roll(30), 1 + dice.roll(9)), "label": "x"}}),
                    1 => json!({"discount": {"amount_minor": 1 + dice.roll(40_000), "label": "x"}, "shipping_fee_minor": 0}),
                    _ => json!({"discount": {"amount_minor": 1 + dice.roll(7), "label": "x"}}),
                };
                let after = minor(&ok(&store, "boss", "POST", &uri, Some(less)).await, "total_minor");
                assert!(after <= total);
                total = after;
            }
            store.steps(&order, &["confirm", "ship"]).await;
            orders.push((order, total));
        }
        audit(&store).await;
        for (round, (order, total)) in orders.iter().enumerate() {
            if round == 7 {
                store.clock().set(at("2026-12-31T17:00:01Z"));
            }
            store.step(order, "deliver").await;
            if *total > 0 {
                store.pays(order, *total).await;
            }
            let seen = store.seen(order).await;
            assert_eq!(minor(&seen["amounts"], "total_minor"), *total, "chốt thuế không đổi tổng");
            let new_year = round >= 7;
            let lines = seen["lines"].as_array().unwrap();
            for part in lines.iter().flat_map(|line| line["parts"].as_array().unwrap()) {
                let rate = match part["sku"].as_str().unwrap() {
                    "A" if new_year => "10%",
                    "A" => "8%",
                    "B" => "10%",
                    "C" => "not_subject",
                    _ => "",
                };
                assert_eq!(part["tax_rate"], rate, "{part}");
            }
            // Trả từng đợt ngẫu nhiên tới hết; đợt cuối trả cả phí giao.
            let parts = lines.iter().flat_map(|line| line["parts"].as_array().unwrap());
            let mut left: Vec<(String, i64)> =
                parts.map(|part| (id(part), minor(part, "quantity"))).collect();
            let mut key = 0;
            while left.iter().any(|(_, count)| *count > 0) {
                key += 1;
                let mut wanted = Vec::new();
                for (part, count) in left.iter_mut().filter(|(_, count)| *count > 0) {
                    let take = if key > 4 { *count } else { dice.roll(*count + 1) };
                    if take > 0 {
                        wanted.push(json!({"part_id": part, "quantity": take}));
                        *count -= take;
                    }
                }
                if wanted.is_empty() {
                    continue;
                }
                let last = left.iter().all(|(_, count)| *count == 0);
                let body = json!({"order_id": id(order), "key": format!("{key}"), "reason": "damaged", "lines": wanted});
                let back = ok(&store, "boss", "POST", "/orders/returns", Some(body)).await;
                let uri = format!("/orders/returns/{}/receive", id(&back));
                ok(&store, "boss", "POST", &uri, Some(json!({"refund_shipping": last}))).await;
                let due = minor(&store.seen(order).await["amounts"], "refund_due_minor");
                if due > 0 {
                    let body = json!({"key": format!("h{key}"), "method": "cod", "amount_minor": due});
                    ok(&store, "boss", "POST", &format!("/orders/{}/refunds", id(order)), Some(body)).await;
                }
            }
            let seen = store.seen(order).await;
            let amounts = &seen["amounts"];
            assert_eq!((minor(amounts, "returned_minor"), minor(amounts, "refunded_minor")), (*total, *total), "{amounts}");
            let tax: i64 = seen["returns"].as_array().unwrap().iter().map(|one| minor(one, "tax_minor")).sum();
            assert_eq!(tax, minor(amounts, "tax_minor"), "thuế trả lại cộng đúng thuế đã bán");
        }
        audit(&store).await;
        for variant in [&a, &b, &c, &d] {
            assert_eq!(store.stock_of(variant).await, (9_000, 0, 9_000));
        }
    })
    .await
    .unwrap();
}
