//! Đơn thật: quà khai theo giá vốn, món đang giảm sẵn, mã đúng nhưng thua khoản khác, hàng không nhận tiền mặt.
use super::*;

fn only(ids: &[&str]) -> Value {
    ids.iter().map(|id| json!({"kind": "variant", "id": id})).collect()
}
fn bg(
    title: &str,
    priority: i64,
    include: &[&str],
    gifts: &[&str],
    buy: i64,
    get: i64,
    percent: &str,
) -> Value {
    json!({"title": title, "name": title, "priority": priority, "include": only(include), "gifts": only(gifts),
        "benefit": {"kind": "buy_get", "percent": percent, "buy_quantity": buy, "get_quantity": get}})
}
async fn at_cost(store: &Store, change: Value) -> String {
    let made = store.drafts(change).await;
    let uri = format!("/promotions/programs/{made}");
    ok(
        store,
        "boss",
        "PUT",
        &format!("{uri}/legal"),
        Some(json!({"exemption": "gift_at_cost", "exemption_reference": "HD-01"})),
    )
    .await;
    ok(store, "boss", "POST", &format!("{uri}/activate"), None).await;
    made
}
async fn returns(store: &Store, seen: &Value, key: &str, variant: &str, count: i64) -> i64 {
    let lines = seen["lines"].as_array().unwrap();
    let part = &lines.iter().find(|l| l["variant_id"] == json!(variant)).unwrap()["parts"][0]["id"];
    let body = json!({"order_id": seen["id"], "key": key, "reason": "defective", "lines": [{"part_id": part, "quantity": count}]});
    let made = id(&ok(store, "boss", "POST", "/orders/returns", Some(body)).await);
    let got = ok(
        store,
        "boss",
        "POST",
        &format!("/orders/returns/{made}/receive"),
        Some(json!({"refund_shipping": false})),
    )
    .await;
    minor(&got, "total_minor")
}

/// Hai quà thường lấp đầy hạn mức của cả hai món A: quà khai giá vốn không được chồng lên.
#[tokio::test]
async fn at_cost_third_gift() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        let (g, h, k) = (
            store.goods("G", 50_000).await,
            store.goods("H", 50_000).await,
            store.goods("K", 30_000).await,
        );
        store.runs(bg("G free", 1, &[&a], &[&g], 1, 1, "100")).await;
        store.runs(bg("H free", 2, &[&a], &[&h], 1, 1, "100")).await;
        at_cost(&store, bg("K free, at cost", 3, &[&a], &[&k], 1, 1, "100")).await;
        let order = store.guest_buys(&[(&a, 2), (&g, 1), (&h, 1), (&k, 1)], json!({})).await;
        let seen = store.seen(&order).await;
        eprintln!("{} {}", seen["amounts"], seen["discounts"]);
        assert!(minor(&seen["amounts"], "discount_minor") <= 100_000, "{}", seen["discounts"]);
    })
    .await
    .unwrap();
}

/// Miễn phí giao khai giá vốn, trên hàng mà quà đã bằng nửa giá.
#[tokio::test]
async fn at_cost_delivery() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g) = (store.goods("A", 100_000).await, store.goods("G", 50_000).await);
        store.runs(bg("G free", 1, &[&a], &[&g], 1, 1, "100")).await;
        at_cost(&store, json!({"title": "Free delivery", "include": only(&[&a]), "benefit": {"kind": "shipping_percent", "percent": "100"}})).await;
        let order = store.guest_buys(&[(&a, 1), (&g, 1)], json!({})).await;
        let seen = store.seen(&order).await;
        eprintln!("{} {}", seen["amounts"], seen["discounts"]);
        let on_fee: i64 = seen["discounts"].as_array().unwrap().iter().filter(|d| d["on_shipping"] == true).map(|d| minor(d, "amount_minor")).sum();
        assert_eq!(on_fee, 0, "{}", seen["discounts"]);
    }).await.unwrap();
}

/// "Món thứ hai nửa giá": thêm đôi tất đang giảm sẵn nửa giá không làm mất ưu đãi của hai áo.
#[tokio::test]
async fn clearance_item() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (shirt, sock) = (store.goods("SHIRT", 300_000).await, store.goods("SOCK", 40_000).await);
        let sale = json!({"org_id": root(&store).as_uuid(), "ends_at": "2026-08-31T00:00:00Z", "items": [{"variant_id": sock, "amount_minor": 20_000}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(sale)).await;
        store.clock().advance(Duration::from_mins(5));
        drain(&store).await;
        store.runs(bg("Second item half price", 1, &[], &[], 1, 1, "50")).await;
        let off = async |lines: &[(&str, i64)]| {
            let seen = store.seen(&store.guest_buys(lines, json!({})).await).await;
            eprintln!("{} {}", seen["amounts"], seen["discounts"]);
            (minor(&seen["amounts"], "discount_minor"), minor(&seen["amounts"], "total_minor"))
        };
        let (without, with) = (off(&[(&shirt, 2)]).await, off(&[(&shirt, 2), (&sock, 1)]).await);
        assert!(with.0 > 0, "without {without:?} with {with:?}");
    }).await.unwrap();
}

/// Mã riêng, đúng, mà thua một chương trình tự áp dụng: lúc xem giá.
#[tokio::test]
async fn code_that_lost() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g) = (store.goods("A", 100_000).await, store.goods("G", 60_000).await);
        store.runs(bg("Buy 2 A get 1", 1, &[&a], &[], 2, 1, "100")).await;
        store
            .runs_with_code("REAL3", bg("Buy 3 A get G", 2, &[&a], &[&g], 3, 1, "100"), json!({}))
            .await;
        let cart = store.guest_cart(&[(&a, 3), (&g, 1)]).await;
        let quote = store.quote("", Some(&cart), typed(&["REAL3"])).await;
        eprintln!("{}", quote);
        assert!(quote.to_string().contains("not_combined"), "{}", quote);
    })
    .await
    .unwrap();
}

/// Nhiều loại quà: thử giỏ = đơn, thuế cộng đúng, trả hàng theo thứ tự nào cũng về đúng tổng.
#[tokio::test]
async fn returns_any_order() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 133_333).await;
        let g = store.goods_with("G", 49_999, json!({"tax_category": "vat.reduced"})).await.1;
        let k = store.goods_with("K", 77_777, json!({"tax_category": "vat.standard"})).await.1;
        store.runs(bg("G free", 1, &[&a], &[&g], 1, 1, "100")).await;
        at_cost(&store, bg("K free, at cost", 2, &[&a], &[&k], 1, 1, "100")).await;
        store.runs(json!({"title": "7%", "priority": 5, "benefit": {"percent": "7"}})).await;
        let mut plans: Vec<Vec<(&str, i64)>> = vec![vec![(&a, 1), (&g, 1), (&a, 2), (&k, 1)], vec![(&k, 1), (&g, 1), (&a, 3)], vec![(&a, 3), (&k, 1), (&g, 1)], vec![(&g, 1), (&a, 1), (&a, 1), (&k, 1), (&a, 1)]];
        for (n, plan) in plans.drain(..).enumerate() {
            let body = json!({"key": format!("s{n}"), "org_id": root(&store).as_uuid(), "name": "Bob Example", "phone": "0912 000 333",
                "lines": [{"variant_id": a, "quantity": 3}, {"variant_id": g, "quantity": 1}, {"variant_id": k, "quantity": 1}],
                "shipping_method": store.pickup, "payment_method": "cod"});
            let order = ok(&store, "boss", "POST", "/orders", Some(body)).await;
            let seen = store.seen(&order).await;
            let total = minor(&seen["amounts"], "total_minor");
            assert_eq!(minor(&seen["amounts"], "net_minor") + minor(&seen["amounts"], "tax_minor"), total);
            let trial = store.tries(&[(&a, 3), (&g, 1), (&k, 1)], json!({})).await;
            assert_eq!(minor(&trial, "total_minor"), total);
            if n == 0 { eprintln!("{} {} {}", seen["amounts"], seen["discounts"], seen["lines"]); }
            for step in ["confirm", "ship", "deliver"] { store.step(&order, step).await; }
            let (mut back, mut trail) = (0, Vec::new());
            for (m, (variant, count)) in plan.iter().enumerate() {
                let one = returns(&store, &seen, &format!("r{n}-{m}"), variant, *count).await;
                back += one;
                trail.push(one);
            }
            eprintln!("{n}: {trail:?}");
            assert_eq!(back, total);
        }
        audit(&store).await;
    }).await.unwrap();
}

/// Mua cốc tặng tất (tất đang giảm sẵn nửa giá), và "món thứ hai nửa giá" trên mọi hàng: cả hai cùng áp dụng.
#[tokio::test]
async fn dropped_program() {
    TestDatabase::run(async |test| {
        let mut seen = Vec::new();
        let store = store(test).await;
        for (n, now) in [20_000, 20_001].into_iter().enumerate() {
            let (mug, shirt, sock) = (store.goods(&format!("MUG{n}"), 200_000).await, store.goods(&format!("SHIRT{n}"), 300_000).await, store.goods(&format!("SOCK{n}"), 40_000).await);
            let sale = json!({"org_id": root(&store).as_uuid(), "ends_at": "2026-08-31T00:00:00Z", "items": [{"variant_id": sock, "amount_minor": now}]});
            ok(&store, "boss", "POST", "/catalog/price-changes", Some(sale)).await;
            store.clock().advance(Duration::from_mins(5));
            drain(&store).await;
            store.runs(bg("Mug: sock free", 1, &[&mug], &[&sock], 1, 1, "100")).await;
            store.runs(bg("Second item half price", 2, &[&shirt, &sock], &[], 1, 1, "50")).await;
            let order = store.seen(&store.guest_buys(&[(&mug, 1), (&shirt, 2), (&sock, 1)], json!({})).await).await;
            eprintln!("sock at {now}: {} {}", order["amounts"], order["discounts"]);
            seen.push(minor(&order["amounts"], "discount_minor"));
        }
        assert_eq!(seen, [170_000, 170_001]);
    }).await.unwrap();
}

/// Cũng mã đó, lúc đặt hàng.
#[tokio::test]
async fn code_that_lost_is_refused() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g) = (store.goods("A", 100_000).await, store.goods("G", 60_000).await);
        store.runs(bg("Buy 2 A get 1", 1, &[&a], &[], 2, 1, "100")).await;
        store.runs_with_code("REAL3", bg("Buy 3 A get G", 2, &[&a], &[&g], 3, 1, "100"), json!({})).await;
        let mut order = store.order("k", 290_000);
        merge(&mut order, json!({"cart_key": store.guest_cart(&[(&a, 3), (&g, 1)]).await, "discount_codes": ["REAL3"]}));
        refused(&store, "", "POST", "/orders/checkout", Some(order), (409, "promotions.code_not_combined")).await;
    }).await.unwrap();
}

/// Hàng không nhận tiền mặt trên mạng: khuyến mại như nhau ở website và ở quầy.
#[tokio::test]
async fn no_cash_goods() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, g) = (store.goods("A", 108_000).await, store.goods("G", 54_000).await);
        let rule = json!({"kind": "no_cash", "reason": "x", "effective_from": "2020-01-01"});
        ok(&store, "boss", "POST", "/catalog/rules", Some(rule)).await;
        drain(&store).await;
        store.runs(bg("G free", 1, &[&a], &[&g], 1, 1, "100")).await;
        store.runs(json!({"title": "10%", "priority": 5})).await;
        let trial = store.tries(&[(&a, 1), (&g, 1)], json!({})).await;
        let settings = json!({"bank_transfer": true});
        let _ = call(&store, "boss", "PUT", &format!("/orders/settings/{}", root(&store).as_uuid()), Some(settings)).await;
        let cart = store.guest_cart(&[(&a, 1), (&g, 1)]).await;
        let quote = store.quote("", Some(&cart), json!({"shipping_method": store.pickup})).await;
        let body = json!({"key": "s", "org_id": root(&store).as_uuid(), "name": "Bob Example", "phone": "0912 000 333",
            "lines": [{"variant_id": a, "quantity": 1}, {"variant_id": g, "quantity": 1}], "shipping_method": store.pickup, "payment_method": "cod"});
        let sold = store.seen(&ok(&store, "boss", "POST", "/orders", Some(body)).await).await;
        let totals = (minor(&trial, "total_minor"), minor(&quote, "total_minor"), minor(&sold["amounts"], "total_minor"));
        eprintln!("{totals:?} {} {}", quote["payment_methods"], sold["amounts"]);
        assert_eq!(totals, (97_200, 97_200, 97_200));
        assert!(!quote["payment_methods"].to_string().contains("cod"));
        audit(&store).await;
    }).await.unwrap();
}
