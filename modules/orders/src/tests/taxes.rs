//! Thuế của một đơn thật: mức theo ngày giao, cách làm tròn của cửa hàng, giá sỉ, combo.

use super::*;

/// Đặt ngày 31/12/2026 (8%), giao ngày 01/01/2027 (10%): đơn chốt 10%, người mua vẫn trả đúng số đã đồng ý.
#[tokio::test]
async fn muc_thue_doi_giua_luc_dat_va_luc_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        // 23:30 ngày 31/12 ở Việt Nam.
        store.clock().set(at("2026-12-31T16:30:00Z"));
        let (crossing, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let (same_year, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let quoted = store.seen(&crossing).await["amounts"].clone();
        assert_eq!((minor(&quoted, "total_minor"), minor(&quoted, "tax_minor")), (138_000, 10_222));
        for order in [&crossing, &same_year] {
            store.steps(order, &["confirm", "ship"]).await;
        }
        store.step(&same_year, "deliver").await;
        // 00:10 ngày 01/01/2027 ở Việt Nam, mới là 17:10 ngày 31/12 theo UTC.
        store.clock().set(at("2026-12-31T17:10:00Z"));
        store.step(&crossing, "deliver").await;
        let after = store.seen(&crossing).await["amounts"].clone();
        assert_eq!(minor(&after, "total_minor"), 138_000);
        assert_eq!((minor(&after, "net_minor"), minor(&after, "tax_minor")), (125_455, 12_545));
        assert_eq!(after["tax_rates"][0]["rate"], "10%");
        assert_eq!((&after["tax_final"], &after["taxed_on"]), (&json!(true), &json!("2027-01-01")));
        let same = store.seen(&same_year).await["amounts"].clone();
        assert_eq!(
            (minor(&same, "tax_minor"), &same["tax_rates"][0]["rate"]),
            (10_222, &json!("8%"))
        );
        assert_eq!((&same["tax_final"], &same["taxed_on"]), (&json!(true), &json!("2026-12-31")));
        // Số dự tính lúc đặt còn nguyên để đối chiếu.
        let read = store.default_tenant();
        let find = read.db().read_latest();
        let parts = find.find::<Part>().filter(Part::ORDER_ID.eq(uuid(&id(&crossing))));
        for part in parts.all().await.unwrap() {
            assert_eq!((part.quoted_tax_rate.as_str(), part.tax_rate.as_str()), ("8%", "10%"));
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Cửa hàng chọn cách làm tròn; người mua trả như nhau.
#[tokio::test]
async fn cach_lam_tron_cua_cua_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let mut variants = Vec::new();
        for n in 0..10 {
            variants.push(store.goods(&format!("H{n}"), 1_005, 9).await);
        }
        let lines: Vec<(&str, i64)> = variants.iter().map(|one| (one.as_str(), 1)).collect();
        let pickup = json!({"shipping_method": store.pickup});
        let (rate, _) = store.guest_buys(&lines, pickup.clone()).await;
        let uri = format!("/orders/settings/{}", root(&store).as_uuid());
        ok(&store, "boss", "PUT", &uri, Some(json!({"tax_method": "per_line"}))).await;
        let (each, _) = store.guest_buys(&lines, pickup).await;
        let tax = |order: &Value| {
            (minor(&order["amounts"], "total_minor"), minor(&order["amounts"], "tax_minor"))
        };
        assert_eq!((tax(&rate), tax(&each)), ((10_050, 744), (10_050, 740)));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Khách sỉ: bảng giá chưa thuế, cộng thuế trên đơn; không bao giờ cao hơn giá mọi người.
#[tokio::test]
async fn gia_nhom_khach() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 99).await;
        let list = ok(&store, "boss", "POST", "/catalog/price-lists", Some(json!({"name": "Sỉ", "org_id": root(&store).as_uuid()}))).await;
        let price = json!({"price_list_id": list["id"], "tax_included": false, "items": [{"variant_id": pan, "amount_minor": 80_000}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(price)).await;
        let group = ok(&store, "boss", "POST", "/customers/groups", Some(json!({"name": "Sỉ", "price_list_id": list["id"], "org_id": root(&store).as_uuid()}))).await;
        let me = json!({"name": "Lan Example", "email": "lan@example.com", "phone": "0912345678"});
        let me = ok(&store, "lan", "PATCH", "/customers/me", Some(me)).await;
        let uri = format!("/customers/groups/{}/members", id(&group));
        ok(&store, "boss", "POST", &uri, Some(json!({"add": [me["id"]]}))).await;
        let order = store.buys("lan", &[(&pan, 3)], json!({"shipping_method": store.pickup})).await;
        let line = &order["lines"][0];
        assert_eq!((minor(line, "unit_price_minor"), &line["price_includes_tax"]), (80_000, &json!(false)));
        // 240.000 chưa thuế + 8% = 259.200, dưới 324.000 của mọi người.
        assert_eq!((minor(line, "net_minor"), minor(line, "tax_minor")), (240_000, 19_200));
        assert_eq!(minor(&order["amounts"], "total_minor"), 259_200);
        // Người khác vẫn trả giá niêm yết; nhân viên nhập đơn cho khách sỉ thì ra giá sỉ.
        let (other, _) = store.guest_buys(&[(&pan, 3)], json!({"shipping_method": store.pickup})).await;
        assert_eq!(minor(&other["amounts"], "total_minor"), 324_000);
        let entered = json!({"key": "nv-1", "org_id": root(&store).as_uuid(), "customer_id": me["id"], "lines": [{"variant_id": pan, "quantity": 3}],
            "shipping_method": store.pickup, "payment_method": "cod"});
        let entered = ok(&store, "clerk", "POST", "/orders", Some(entered)).await;
        assert_eq!(minor(&entered, "total_minor"), 259_200);
        // Đơn nhân viên nhập cho khách có tài khoản thì khách thấy trong trang của mình.
        let (_, mine) = call(&store, "lan", "GET", "/orders/me", None).await;
        assert_eq!(mine["data"].as_array().unwrap().len(), 2);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Combo có hai mức thuế: chia theo giá lẻ từng món, lưu vào đơn, và giữ kho theo món chứ không theo combo.
#[tokio::test]
async fn combo_chia_theo_mon() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pot = store.taxed_goods("NOI", 200_000, Some("vat.standard_reducible"), 10).await;
        let wine = store.taxed_goods("RUOU", 100_000, Some("vat.standard"), 10).await;
        let set = goods_combo(&store, "BO", 250_000, &[(&pot, 1), (&wine, 2)]).await;
        let (order, _) =
            store.guest_buys(&[(&set, 2)], json!({"shipping_method": store.pickup})).await;
        let line = &order["lines"][0];
        assert_eq!((minor(line, "quantity"), minor(line, "total_minor")), (2, 500_000));
        let parts = line["parts"].as_array().unwrap();
        // 500.000 chia theo giá lẻ 200.000 : 2 × 100.000.
        let split: Vec<_> = parts
            .iter()
            .map(|part| {
                (
                    text(&part["sku"]),
                    minor(part, "quantity"),
                    minor(part, "total_minor"),
                    text(&part["tax_rate"]),
                )
            })
            .collect();
        assert_eq!(
            split,
            [("NOI".into(), 2, 250_000, "8%".into()), ("RUOU".into(), 4, 250_000, "10%".into())]
        );
        assert_eq!(
            (store.stock_of(&pot).await, store.stock_of(&wine).await),
            ((10, 2, 8), (10, 4, 6))
        );
        store.steps(&order, &["confirm", "ship"]).await;
        assert_eq!(
            (store.stock_of(&pot).await, store.stock_of(&wine).await),
            ((8, 0, 8), (6, 0, 6))
        );
        audit(&store).await;
    })
    .await
    .unwrap();
}

async fn goods_combo(store: &Store, sku: &str, price: i64, parts: &[(&str, i64)]) -> String {
    let body = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": format!("Bộ {sku}")}],
        "variants": [{"sku": sku, "price": {"amount_minor": price}}]});
    let made = ok(store, "boss", "POST", "/catalog/products", Some(body)).await;
    let (product, variant) = (id(&made), id(&made["variants"][0]));
    let list: Vec<Value> =
        parts.iter().map(|(id, count)| json!({"variant_id": id, "quantity": count})).collect();
    let uri = format!("/catalog/products/{product}/variants/{variant}/components");
    ok(store, "boss", "PUT", &uri, Some(json!({"components": list}))).await;
    ok(store, "boss", "POST", &format!("/catalog/products/{product}/put-on-sale"), None).await;
    variant
}

/// Hàng chưa có nhãn thuế lúc đặt: đơn nói rõ chưa biết; có nhãn trước lúc giao thì chốt theo nhãn đó.
#[tokio::test]
async fn hang_chua_co_nhan_thue() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.taxed_goods("CHAO", 108_000, None, 9).await;
        let pickup = json!({"shipping_method": store.pickup});
        let (order, _) = store.guest_buys(&[(&pan, 1)], pickup).await;
        let amounts = &order["amounts"];
        assert_eq!((minor(amounts, "tax_minor"), &amounts["tax_known"]), (0, &json!(false)));
        let product = text(&store.seen(&order).await["lines"][0]["product_id"]);
        let label = json!({"tax_category": "vat.standard_reducible"});
        ok(&store, "boss", "PATCH", &format!("/catalog/products/{product}"), Some(label)).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let after = store.seen(&order).await["amounts"].clone();
        assert_eq!((minor(&after, "total_minor"), minor(&after, "tax_minor")), (108_000, 8_000));
        assert_eq!(after["tax_known"], json!(true));
        audit(&store).await;
    })
    .await
    .unwrap();
}
