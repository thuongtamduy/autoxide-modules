//! Khuyến mại trong một đơn thật, qua `orders`: tính đúng, chép vào đơn, thuế tính sau giảm, trả hàng một phần thì hoàn đúng phần.

use super::*;

/// Giảm theo phần trăm: người mua thấy trước, đơn chép lại kèm giải thích, thuế tính trên giá đã giảm.
#[tokio::test]
async fn giam_phan_tram_tren_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (pan, cup) = (store.goods("CHAO", 108_000).await, store.goods("COC", 54_000).await);
        let program = store.runs(json!({})).await;
        let cart = store.guest_cart(&[(&pan, 2), (&cup, 1)]).await;
        let seen = store.quote("", Some(&cart), json!({})).await;
        assert_eq!(
            (minor(&seen, "goods_minor"), minor(&seen, "discount_minor")),
            (270_000, 27_000)
        );
        assert_eq!(seen["discounts"][0]["label"], "Giảm 10% mọi hàng");
        assert_eq!(
            seen["discounts"][0]["explanation"],
            "Giảm 10% trên 270.000 đ tiền hàng được áp dụng: bớt 27.000 đ"
        );
        assert_eq!(counted(&store, &program).await, (0, 0), "xem giá không lấy lượt nào");
        let order = store.checks_out("", Some(&cart), json!({})).await;
        let order = store.seen(&order).await;
        // 270.000 - 27.000 = 243.000 đã gồm 8%: 18.000; phí giao 30.000 gồm 8%: 2.222.
        assert_eq!(minor(&order["amounts"], "total_minor"), 273_000);
        assert_eq!(minor(&order["amounts"], "tax_minor"), 20_222);
        assert_eq!(counted(&store, &program).await, (1, 27_000));
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Sửa, dừng, đóng chương trình sau đó không đổi đơn đã đặt.
#[tokio::test]
async fn don_giu_anh_chup() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({})).await;
        let order = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let before = store.seen(&order).await;
        let uri = format!("/promotions/programs/{program}");
        let stop = Some(json!({"reason": "mistake"}));
        ok(&store, "boss", "POST", &format!("{uri}/pause"), stop.clone()).await;
        let change =
            json!({"program": plan(json!({"title": "Giảm 20%", "benefit": {"percent": "20"}}))});
        ok(&store, "boss", "PUT", &uri, Some(change)).await;
        ok(&store, "boss", "POST", &format!("{uri}/activate"), None).await;
        assert_eq!(store.seen(&order).await, before);
        let next = store.guest_buys(&[(&pan, 1)], json!({})).await;
        assert_eq!(minor(&store.seen(&next).await["amounts"], "discount_minor"), 20_000);
        ok(&store, "boss", "POST", &format!("{uri}/end"), stop).await;
        let last = store.guest_buys(&[(&pan, 1)], json!({})).await;
        assert_eq!(minor(&store.seen(&last).await["amounts"], "discount_minor"), 0);
        assert_eq!(store.seen(&order).await, before);
        assert_eq!(counted(&store, &program).await, (2, 30_000));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mua 2 tặng 1: trả lại một món thì hoàn đúng phần của món đó trong giá cả bộ, không ai giữ quà mà lấy lại đủ tiền.
#[tokio::test]
async fn tra_mot_phan_bo_mua_tang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let gift = json!({"name": "Mua 2 tặng 1", "title": "Mua 2 tặng 1",
            "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}});
        let program = store.runs(gift).await;
        let order = store.guest_buys(&[(&pan, 3)], json!({})).await;
        for step in ["confirm", "ship", "deliver"] {
            store.step(&order, step).await;
        }
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "discount_minor"), 100_000);
        let part = &seen["lines"][0]["parts"][0]["id"];
        let mut back = 0;
        for key in ["1", "2", "3"] {
            let body = json!({"order_id": seen["id"], "key": key, "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
            let made = id(&ok(&store, "boss", "POST", "/orders/returns", Some(body)).await);
            let uri = format!("/orders/returns/{made}/receive");
            let got = minor(&ok(&store, "boss", "POST", &uri, Some(json!({}))).await, "total_minor");
            assert!((66_666..=66_667).contains(&got), "{got}");
            back += got;
        }
        assert_eq!(back, 200_000, "trả hết thì hoàn đúng tiền đã trả, không hơn không kém");
        // Trả hàng không trả lại lượt: chương trình đã cho rồi.
        drain(&store).await;
        assert_eq!(counted(&store, &program).await, (1, 100_000));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Giá theo số lượng, giảm mỗi món, và giảm phí giao cùng lúc; chọn nhận tại cửa hàng thì không còn phí nào để giảm.
#[tokio::test]
async fn nhieu_khoan_cung_luc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (pan, cup) = (store.goods("CHAO", 100_000).await, store.goods("COC", 50_000).await);
        let tiers = json!({"name": "Theo số lượng", "title": "Mua nhiều giảm nhiều", "include": [{"kind": "variant", "id": pan}],
            "benefit": {"kind": "tiers", "percent": null, "tiers": [{"from_quantity": 3, "percent": "5"}, {"from_quantity": 5, "price_minor": 90_000}]}});
        store.runs(tiers).await;
        store.runs(json!({"title": "Bớt 5.000 mỗi cốc", "include": [{"kind": "variant", "id": cup}],
            "benefit": {"kind": "amount_each", "percent": null, "amount_minor": 5_000}})).await;
        let ship = store.runs(json!({"title": "Miễn phí giao từ 300.000", "min_amount_minor": 300_000,
            "benefit": {"kind": "shipping_percent", "percent": "100"}})).await;
        let cart = store.guest_cart(&[(&pan, 3), (&cup, 2)]).await;
        let seen = store.quote("", Some(&cart), json!({})).await;
        // 5% của 300.000, 2 × 5.000, và cả 30.000 phí giao.
        assert_eq!(minor(&seen, "discount_minor"), 25_000);
        assert_eq!((minor(&seen, "shipping_minor"), minor(&seen, "total_minor")), (0, 375_000));
        let last = &seen["discounts"][2];
        assert_eq!((&last["on_shipping"], &last["amount_minor"]), (&json!(true), &json!(30_000)));
        let pickup = store.quote("", Some(&cart), json!({"shipping_method": store.pickup})).await;
        assert_eq!(pickup["discounts"].as_array().unwrap().len(), 2);
        // Chưa chọn cách giao thì chưa nói gì về phí.
        let unset = store.quote("", Some(&cart), json!({"shipping_method": null})).await;
        assert_eq!(minor(&unset, "total_minor"), 375_000);
        store.checks_out("", Some(&cart), json!({})).await;
        assert_eq!(counted(&store, &ship).await, (1, 30_000));
        // Năm cái: tới bậc giá 90.000.
        let five = store.guest_cart(&[(&pan, 5)]).await;
        assert_eq!(minor(&store.quote("", Some(&five), json!({})).await, "discount_minor"), 50_000);
        assert_eq!(audit(&store).await, 3);
    })
    .await
    .unwrap();
}

/// Nhắm theo danh mục (kể cả danh mục con), thương hiệu, và loại trừ.
#[tokio::test]
async fn nham_danh_muc_thuong_hieu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let category = async |name: &str, parent: Option<&str>| {
            let body = json!({"parent_id": parent, "translations": [{"locale": "vi", "name": name}]});
            id(&ok(&store, "boss", "POST", "/catalog/categories", Some(body)).await)
        };
        let kitchen = category("Bếp", None).await;
        let pans = category("Chảo", Some(&kitchen)).await;
        let brand = id(&ok(&store, "boss", "POST", "/catalog/brands", Some(json!({"name": "Ví Dụ"}))).await);
        let (_, pan) = store.goods_with("CHAO", 100_000, json!({"category_ids": [pans]})).await;
        let (_, pot) = store.goods_with("NOI", 200_000, json!({"category_ids": [kitchen], "brand_id": brand})).await;
        let cup = store.goods("COC", 50_000).await;
        store.runs(json!({"include": [{"kind": "category", "id": kitchen}], "exclude": [{"kind": "brand", "id": brand}]})).await;
        let trial = store.tries(&[(&pan, 1), (&pot, 1), (&cup, 1)], json!({})).await;
        let off: Vec<i64> = trial["lines"].as_array().unwrap().iter().map(|one| minor(one, "discount_minor")).collect();
        assert_eq!(off, [10_000, 0, 0]);
        assert_eq!(minor(&trial, "total_minor"), 340_000);
        // Chương trình nhắm chính thương hiệu đó.
        store.runs(json!({"title": "Hàng Ví Dụ", "include": [{"kind": "brand", "id": brand}], "benefit": {"kind": "amount", "percent": null, "amount_minor": 30_000}})).await;
        let trial = store.tries(&[(&pan, 1), (&pot, 1), (&cup, 1)], json!({})).await;
        assert_eq!(minor(&trial, "discount_minor"), 40_000);
    })
    .await
    .unwrap();
}

/// Chỉ cho một nhóm khách, chỉ đơn đầu tiên, mỗi người một số lượt: người chưa đăng nhập phải đăng nhập, người ngoài nhóm không được.
#[tokio::test]
async fn dieu_kien_nguoi_mua() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let root = root(&store).as_uuid();
        let group = id(&ok(&store, "boss", "POST", "/customers/groups", Some(json!({"name": "Thân thiết", "org_id": root}))).await);
        let friends = store.runs(json!({"title": "Khách thân thiết", "group_ids": [group]})).await;
        let first = store.runs(json!({"title": "Đơn đầu tiên", "first_order": true, "benefit": {"kind": "amount", "percent": null, "amount_minor": 20_000}})).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        assert_eq!(minor(&store.quote("", Some(&cart), json!({})).await, "discount_minor"), 0);
        // Lan: đơn đầu, chưa ở nhóm nào.
        let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "discount_minor"), 20_000);
        // Vào nhóm; đơn thứ hai chỉ còn giảm của nhóm.
        let customer = json!({"org_id": root, "name": "Lan Example", "email": "lan@example.com"});
        let customer = id(&ok(&store, "boss", "POST", "/customers", Some(customer)).await);
        let trial = async |change: Value| {
            let mut own = json!({"customer_id": customer, "first_order": false});
            merge(&mut own, change);
            store.tries(&[(&pan, 1)], own).await
        };
        let reasons = |trial: &Value| -> Vec<String> {
            let steps = trial["steps"].as_array().unwrap().iter();
            steps.map(|step| step["reason"].as_str().unwrap_or("ok").to_owned()).collect()
        };
        assert_eq!(reasons(&trial(json!({})).await), ["not_for_buyer", "not_first_order"]);
        let members = json!({"add": [customer]});
        ok(&store, "boss", "POST", &format!("/customers/groups/{group}/members"), Some(members)).await;
        assert_eq!(minor(&trial(json!({})).await, "discount_minor"), 10_000);
        assert_eq!(reasons(&store.tries(&[(&pan, 1)], json!({})).await), ["sign_in", "sign_in"]);
        assert_eq!(counted(&store, &friends).await, (0, 0));
        assert_eq!(counted(&store, &first).await, (1, 20_000));
        // Huỷ đơn đầu: lần sau lại là đơn đầu, và lượt đã trả.
        store.step(&order, "cancel").await;
        assert_eq!(counted(&store, &first).await, (0, 0));
        let again = store.buys("lan", &[(&pan, 1)], json!({})).await;
        assert_eq!(minor(&store.seen(&again).await["amounts"], "discount_minor"), 20_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Giới hạn mỗi người, tổng lượt, ngân sách: hết thì thôi áp dụng, đơn vẫn đặt được giá thường.
#[tokio::test]
async fn het_luot_het_tien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let each = store.runs(json!({"title": "Mỗi người một lần", "max_uses_per_buyer": 1})).await;
        let off = |order: Value| minor(&order["amounts"], "discount_minor");
        let bought = async |who: &str| {
            off(store.seen(&store.buys(who, &[(&pan, 1)], json!({})).await).await)
        };
        assert_eq!(
            (bought("lan").await, bought("lan").await, bought("minh").await),
            (10_000, 0, 10_000)
        );
        let guest =
            async || off(store.seen(&store.guest_buys(&[(&pan, 1)], json!({})).await).await);
        assert_eq!(guest().await, 0, "khách vãng lai không đếm được nên không được");
        ok(
            &store,
            "boss",
            "POST",
            &format!("/promotions/programs/{each}/end"),
            Some(json!({"reason": "other"})),
        )
        .await;
        let two = store.runs(json!({"title": "Hai đơn đầu", "max_uses": 2})).await;
        assert_eq!((guest().await, guest().await, guest().await), (10_000, 10_000, 0));
        assert_eq!(counted(&store, &two).await, (2, 20_000));
        let money = store.runs(json!({"title": "Quỹ 25.000", "budget_minor": 25_000})).await;
        // Còn 5.000 mà đơn cần 10.000: không cho nửa vời.
        assert_eq!((guest().await, guest().await, guest().await), (10_000, 10_000, 0));
        assert_eq!(counted(&store, &money).await, (2, 20_000));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Tắt cho một nơi bán: nút gần nơi bán nhất quyết. (Cửa hàng không có trong cây thử ở `isolation.rs`.)
#[tokio::test]
async fn gio_bat_dau_ket_thuc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store
            .runs(json!({"starts_at": "2026-08-20T17:00:00Z", "ends_at": "2026-08-21T17:00:00Z"}))
            .await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let off = async || minor(&store.quote("", Some(&cart), json!({})).await, "discount_minor");
        for (now, expected) in [
            ("2026-08-20T16:59:59.999999Z", 0),
            ("2026-08-20T17:00:00Z", 10_000),
            ("2026-08-21T16:59:59.999999Z", 10_000),
            ("2026-08-21T17:00:00Z", 0),
        ] {
            store.clock().set(at(now));
            assert_eq!(off().await, expected, "{now}");
        }
    })
    .await
    .unwrap();
}

/// Lúc đặt mà khuyến mại vừa đổi thì người mua được báo, không âm thầm trả giá khác.
#[tokio::test]
async fn doi_gia_giua_luc_xem_va_dat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({})).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let mut order = store.order("k", 120_000);
        order["cart_key"] = json!(cart);
        let uri = format!("/promotions/programs/{program}/pause");
        ok(&store, "boss", "POST", &uri, Some(json!({"reason": "mistake"}))).await;
        let (status, answer) = call(&store, "", "POST", "/orders/checkout", Some(order)).await;
        assert_eq!(status.as_u16(), 409, "{answer}");
        assert_eq!(counted(&store, &program).await, (0, 0));
        assert_eq!(audit(&store).await, 0);
    })
    .await
    .unwrap();
}
