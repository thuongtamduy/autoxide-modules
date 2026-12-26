//! Giỏ hàng: của tài khoản, của khách vãng lai, gộp, và giá luôn từ máy chủ.

use super::*;

async fn view(store: &Store, who: &str, key: Option<&str>) -> Value {
    ok(store, who, "POST", "/orders/cart/view", Some(json!({"cart_key": key}))).await
}

async fn set(store: &Store, who: &str, key: Option<&str>, variant: &str, count: i64) -> Value {
    let body = json!({"cart_key": key, "variant_id": variant, "quantity": count});
    ok(store, who, "POST", "/orders/cart/lines", Some(body)).await
}

fn counts(cart: &Value) -> Vec<(String, i64)> {
    let lines = cart["lines"].as_array().unwrap().iter();
    lines.map(|line| (text(&line["sku"]), minor(line, "quantity"))).collect()
}

#[tokio::test]
async fn gio_khach_vang_lai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (pan, cup) =
            (store.goods("CHAO", 108_000, 5).await, store.goods("COC", 54_000, 5).await);
        assert_eq!(counts(&view(&store, "", None).await), []);
        let cart = set(&store, "", None, &pan, 2).await;
        let key = text(&cart["cart_key"]);
        assert!(key.len() >= 43, "khoá phải đủ 256 bit: {key}");
        // Khoá chỉ hiện một lần.
        let cart = set(&store, "", Some(&key), &cup, 1).await;
        assert_eq!(cart["cart_key"], Value::Null);
        assert_eq!(counts(&cart), [("CHAO".into(), 2), ("COC".into(), 1)]);
        assert_eq!((minor(&cart, "goods_minor"), minor(&cart, "tax_minor")), (270_000, 20_000));
        // Thêm vào số đang có; đặt về 0 là bỏ.
        let more = json!({"cart_key": key, "variant_id": cup, "quantity": 2, "add": true});
        let cart = ok(&store, "", "POST", "/orders/cart/lines", Some(more)).await;
        assert_eq!(counts(&cart), [("CHAO".into(), 2), ("COC".into(), 3)]);
        assert_eq!(counts(&set(&store, "", Some(&key), &pan, 0).await), [("COC".into(), 3)]);
        // Khoá do client tự đặt không mở được giỏ nào, và không được nhận làm khoá: máy chủ cấp khoá khác.
        let made_up = "a".repeat(43);
        assert_eq!(counts(&view(&store, "", Some(&made_up)).await), []);
        let other = set(&store, "", Some(&made_up), &pan, 1).await;
        assert_ne!(text(&other["cart_key"]), made_up);
        assert_eq!(counts(&view(&store, "", Some(&made_up)).await), []);
        // Database không giữ khoá thô.
        let read = store.default_tenant();
        let carts = read.db().read_latest().find::<crate::entity::Cart>().all().await.unwrap();
        assert_eq!(carts.len(), 2);
        assert!(carts.iter().all(|cart| cart.key_hash.as_deref() != Some(key.as_str())));
    })
    .await
    .unwrap();
}

/// Không trường nào của lệnh nhận giá; giá đổi ở `catalog` thì giỏ đổi theo ngay.
#[tokio::test]
async fn gia_chi_tu_may_chu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 5).await;
        for field in ["price", "unit_price_minor", "amount_minor", "total_minor"] {
            let mut body = json!({"variant_id": pan, "quantity": 1});
            body[field] = json!(1);
            let (status, answer) = call(&store, "", "POST", "/orders/cart/lines", Some(body)).await;
            assert!(status.as_u16() == 422 || status.as_u16() == 400, "{field}: {answer}");
        }
        let key = text(&set(&store, "", None, &pan, 1).await["cart_key"]);
        let raise = json!({"items": [{"variant_id": pan, "amount_minor": 216_000}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(raise)).await;
        assert_eq!(minor(&view(&store, "", Some(&key)).await, "goods_minor"), 216_000);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dang_nhap_thi_gop_gio() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (pan, cup) =
            (store.goods("CHAO", 108_000, 9).await, store.goods("COC", 54_000, 9).await);
        set(&store, "lan", None, &pan, 1).await;
        let key = text(&set(&store, "", None, &pan, 2).await["cart_key"]);
        set(&store, "", Some(&key), &cup, 1).await;
        // Đang đăng nhập thì khoá giỏ gửi kèm không có nghĩa gì: không đọc được giỏ của người khác qua phiên của mình.
        assert_eq!(counts(&view(&store, "minh", Some(&key)).await), []);
        for _ in 0..2 {
            let body = json!({"cart_key": key});
            let cart = ok(&store, "lan", "POST", "/orders/cart/merge", Some(body)).await;
            assert_eq!(
                counts(&cart),
                [("CHAO".into(), 3), ("COC".into(), 1)],
                "gộp lần hai không cộng nữa"
            );
        }
        assert_eq!(counts(&view(&store, "", Some(&key)).await), [], "giỏ cũ không còn");
        let (status, _) =
            call(&store, "", "POST", "/orders/cart/merge", Some(json!({"cart_key": key}))).await;
        assert_eq!(status.as_u16(), 401);
    })
    .await
    .unwrap();
}

/// Hàng hết, ngừng bán, không có giá thì nằm lại trong giỏ kèm lý do, và không cộng vào tiền.
#[tokio::test]
async fn dong_khong_mua_duoc_noi_ly_do() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (pan, cup) =
            (store.goods("CHAO", 108_000, 2).await, store.goods("COC", 54_000, 9).await);
        let lamp = store.goods("DEN", 50_000, 9).await;
        let key = store.guest_cart(&[(&pan, 3), (&cup, 1), (&lamp, 1)]).await;
        let product = text(&view(&store, "", Some(&key)).await["lines"][2]["product_id"]);
        let stop = format!("/catalog/products/{product}/stop-selling");
        ok(&store, "boss", "POST", &stop, None).await;
        let cart = view(&store, "", Some(&key)).await;
        let problems: Vec<_> =
            cart["lines"].as_array().unwrap().iter().map(|line| line["problem"].clone()).collect();
        assert_eq!(problems, [json!("out_of_stock"), Value::Null, json!("not_on_sale")]);
        assert_eq!(minor(&cart, "goods_minor"), 54_000);
        let unknown = json!({"cart_key": key, "variant_id": Uuid::now_v7(), "quantity": 1});
        let expected = (404, "orders.variant_not_found");
        refused(&store, "", "POST", "/orders/cart/lines", Some(unknown), expected).await;
        // Đặt cả giỏ thì bị từ chối, nêu đúng biến thể không mua được; không có gì thành đơn.
        let mut order = store.order("k", 84_000);
        order["cart_key"] = json!(key);
        let expected = (409, "orders.lines_not_sellable");
        let answer = refused(&store, "", "POST", "/orders/checkout", Some(order), expected).await;
        assert_eq!(super::problems(&answer), [format!("{lamp}:not_on_sale")]);
        assert_eq!(audit(&store).await, 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gio_cu_thi_xoa() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 2).await;
        let key = store.guest_cart(&[(&pan, 1)]).await;
        set(&store, "lan", None, &pan, 1).await;
        pass(&store, Duration::from_days(31)).await;
        assert_eq!(counts(&view(&store, "", Some(&key)).await), []);
        assert_eq!(counts(&view(&store, "lan", None).await), [("CHAO".into(), 1)]);
        pass(&store, Duration::from_days(160)).await;
        assert_eq!(counts(&view(&store, "lan", None).await), []);
    })
    .await
    .unwrap();
}
