//! `shipping`, `promotions` và `orders` THẬT cùng lúc: phí hãng báo → giảm phí giao → tổng đơn → thu hộ; kiện huỷ, gói lại, hàng về, trả hàng, tách và gộp khách không làm lệch khoản giảm.

use autoxide_kernel::access::Principal;

use super::*;

const PROMOTE: [&str; 6] = [
    "promotions.read",
    "promotions.write",
    "promotions.publish",
    "promotions.codes.read",
    "promotions.codes.manage",
    "promotions.manage",
];

fn rights() -> Vec<&'static str> {
    everything().into_iter().chain(PROMOTE).chain(["orders.returns.manage"]).collect()
}

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), rights().into_iter().map(str::to_owned))
}

/// Cửa hàng của [`stock_up`], có thêm module khuyến mại.
async fn store(test: &TestDatabase) -> Store {
    let app = builder(test).module(promotions::module()).user("boss", BOSS, &rights());
    let store = stock_up(app.build().await.unwrap()).await;
    settle_in(&store, root(&store).as_uuid()).await;
    store
}

/// Khai thương nhân thực hiện khuyến mại ở nút `org`.
async fn settle_in(app: &TestApp, org: Uuid) {
    let own = json!({"seller_name": "Cửa hàng Ví Dụ", "seller_address": "1 Đường Ví Dụ", "seller_phone": "+842800000000", "area": "Toàn quốc"});
    ok(app, "boss", "PUT", &format!("/promotions/settings/{org}"), Some(own)).await;
}

/// Chương trình `benefit` ở nút `org`, đang chạy; có `code` thì chỉ mở bằng mã đó. Trả ID.
async fn runs(app: &TestApp, org: Uuid, name: &str, benefit: Value, code: Option<&str>) -> String {
    let trigger = if code.is_some() { "code" } else { "automatic" };
    let program = json!({"name": name, "title": name, "benefit": benefit, "trigger": trigger,
        "starts_at": "2026-12-20T03:00:00Z", "ends_at": "2026-12-31T17:00:00Z"});
    let body = json!({"org_id": org, "program": program});
    let made = id(&ok(app, "boss", "POST", "/promotions/programs", Some(body)).await);
    ok(app, "boss", "POST", &format!("/promotions/programs/{made}/activate"), None).await;
    if let Some(code) = code {
        let body = json!({"program_id": made, "code": code, "terms": {}});
        ok(app, "boss", "POST", "/promotions/codes", Some(body)).await;
    }
    made
}

/// Giảm `percent`% phí giao.
fn off_fee(percent: &str) -> Value {
    json!({"kind": "shipping_percent", "percent": percent})
}

fn off_goods(percent: &str) -> Value {
    json!({"kind": "percent", "percent": percent})
}

/// (số lượt, số tiền) mà chương trình đang đếm.
async fn counted(app: &TestApp, who: &str, program: &str) -> (i64, i64) {
    let seen = ok(app, who, "GET", &format!("/promotions/programs/{program}"), None).await;
    (minor(&seen, "used_count"), minor(&seen, "used_minor"))
}

/// (giảm tiền hàng, phí giao sau giảm, tổng, khoản giảm trên phí giao) của đơn.
fn sums(order: &Value) -> (i64, i64, i64, i64) {
    let all = &order["amounts"];
    let rows = order["discounts"].as_array().unwrap().iter();
    let on_fee = rows.filter(|row| row["on_shipping"] == true);
    let on_fee = on_fee.map(|row| minor(row, "amount_minor")).sum();
    let [goods, fee, total] =
        ["discount_minor", "shipping_minor", "total_minor"].map(|name| minor(all, name));
    (goods, fee, total, on_fee)
}

/// Tiền hãng giả được nhờ thu cho kiện.
fn asked(store: &Store, parcel: &Value) -> i64 {
    store.carrier().0.lock().unwrap().bookings[&uuid(&id(parcel))].2
}

/// Hãng báo phí 20.000 (hỏi từng đơn), khuyến mại bớt nửa; người mua thấy, đặt, hãng thu hộ và đơn ghi nhận đều cùng một số. Hàng trả lại thì hoàn đúng phí đã trả, không phải phí của hãng.
#[tokio::test]
async fn phi_hang_bao_roi_giam_roi_thu_ho() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let org = root(&store).as_uuid();
        let pan = store.goods("CHAO", 200_000, 9).await;
        let live = json!({"org_id": org, "service": {"kind": "carrier", "name": "Hãng báo giá", "carrier": "fake", "live_fee": true}});
        let live = id(&ok(&store, "boss", "POST", "/shipping/services", Some(live)).await);
        let goods = runs(&store, org, "Giảm 10%", off_goods("10"), None).await;
        let ship = runs(&store, org, "Nửa phí giao", off_fee("50"), None).await;
        // Người mua đi từ giỏ hàng: xem trước và đặt thật ra cùng một số.
        let line = json!({"variant_id": pan, "quantity": 1});
        let cart = text(&ok(&store, "", "POST", "/orders/cart/lines", Some(line)).await["cart_key"]);
        let to = json!({"province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"});
        let way = chosen(&live);
        let quote = json!({"cart_key": cart, "shipping_method": way, "address": to});
        let quote = ok(&store, "", "POST", "/orders/checkout/quote", Some(quote)).await;
        // 200.000 − 20.000 + 20.000 / 2.
        assert_eq!((minor(&quote, "shipping_minor"), minor(&quote, "total_minor")), (10_000, 190_000));
        let body = json!({"cart_key": cart, "checkout_key": "k1", "expected_total_minor": 190_000, "name": "Ada Example", "email": "ada@example.com",
            "phone": "0912345678", "address": to, "shipping_method": way, "payment_method": "cod"});
        let order = ok(&store, "", "POST", "/orders/checkout", Some(body)).await["order"].clone();
        ok(&store, "boss", "POST", &format!("/orders/{}/confirm", id(&order)), None).await;
        assert_eq!(sums(&store.order_seen(&order).await), (20_000, 10_000, 190_000, 10_000));
        let parcel = store.pack(&order).await;
        assert_eq!((minor(&parcel, "cash_minor"), minor(&parcel, "goods_minor")), (190_000, 180_000));
        assert_eq!(asked(&store, &parcel), 190_000);
        store.app.clock().set(at("2026-12-21T09:00:00Z"));
        let said = json!([{"id": "1", "code": parcel["tracking_code"], "status": "delivered", "at": "2026-12-21T08:00:00Z", "collected": 190_000}]);
        store.tells(said).await;
        drain(&store).await;
        let seen = store.order_seen(&order).await;
        assert_eq!((&seen["status"], minor(&seen["amounts"], "paid_minor")), (&json!("delivered"), 190_000));
        assert_eq!(sums(&seen), (20_000, 10_000, 190_000, 10_000), "chốt thuế không đổi số nào");
        assert_eq!(store.cash_of(&parcel).await["problem"], Value::Null);
        // Trả hàng, hoàn cả phí giao: 180.000 + 10.000.
        let part = &seen["lines"][0]["parts"][0]["id"];
        let back = json!({"order_id": order["id"], "key": "r", "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
        let back = id(&ok(&store, "boss", "POST", "/orders/returns", Some(back)).await);
        let uri = format!("/orders/returns/{back}/receive");
        let got = ok(&store, "boss", "POST", &uri, Some(json!({"refund_shipping": true}))).await;
        assert_eq!(minor(&got, "total_minor"), 190_000);
        drain(&store).await;
        assert_eq!(counted(&store, "boss", &goods).await, (1, 20_000));
        assert_eq!(counted(&store, "boss", &ship).await, (1, 10_000));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Bảng phí miễn phí giao từ một mức xét tiền hàng SAU giảm; phí về 0 thì mã giảm phí giao không còn gì để giảm; nhận tại cửa hàng cũng vậy.
#[tokio::test]
async fn mien_phi_giao_tu_mot_muc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let org = root(&store).as_uuid();
        let pan = store.goods("CHAO", 200_000, 9).await;
        let rates = json!({"rates": [{"fee_minor": 30_000, "free_from_minor": 190_000, "min_days": 1, "max_days": 3}]});
        let body = service_body(org, "Miễn phí từ 190.000", "own");
        let way = id(&ok(&store, "boss", "POST", "/shipping/services", Some(body)).await);
        ok(&store, "boss", "POST", &format!("/shipping/services/{way}/tariffs"), Some(rates)).await;
        let ship = runs(&store, org, "Miễn phí giao", off_fee("100"), Some("FREESHIP")).await;
        let line = json!({"variant_id": pan, "quantity": 1});
        let cart = text(&ok(&store, "", "POST", "/orders/cart/lines", Some(line)).await["cart_key"]);
        let quote = async |way: &str, codes: &[&str]| {
            let body = json!({"cart_key": cart, "shipping_method": chosen(way), "discount_codes": codes,
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}});
            let seen = ok(&store, "", "POST", "/orders/checkout/quote", Some(body)).await;
            let refused = seen["refused_codes"].as_array().map_or(0, Vec::len);
            (minor(&seen, "shipping_minor"), minor(&seen, "total_minor"), refused)
        };
        // 200.000 đủ mức: phí đã là 0, mã không giảm được gì.
        assert_eq!(quote(&way, &["FREESHIP"]).await, (0, 200_000, 1));
        assert_eq!(quote(&store.pickup, &["FREESHIP"]).await, (0, 200_000, 1));
        // Giảm 10% còn 180.000: dưới mức, phí 30.000 trở lại, và mã xoá nó.
        runs(&store, org, "Giảm 10%", off_goods("10"), None).await;
        assert_eq!(quote(&way, &[]).await, (30_000, 210_000, 0));
        assert_eq!(quote(&way, &["FREESHIP"]).await, (0, 180_000, 0));
        assert_eq!(counted(&store, "boss", &ship).await, (0, 0), "xem trước không tính lượt");
    })
    .await
    .unwrap();
}

/// Huỷ kiện, gói lại, hạ phí giao khi hãng đang giữ vận đơn, hàng về rồi đóng đơn: khoản giảm phí giao giữ nguyên tới khi đơn huỷ, và huỷ thì trả đủ lượt.
#[tokio::test]
async fn huy_kien_khong_lech_khoan_giam() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let org = root(&store).as_uuid();
        let pan = store.goods("CHAO", 100_000, 9).await;
        let ship = runs(&store, org, "Bớt 40% phí giao", off_fee("40"), None).await;
        let (order, one) = store.packed(&store.fake, &pan).await;
        // 100.000 + 25.000 − 10.000.
        assert_eq!(sums(&order), (0, 15_000, 115_000, 10_000));
        assert_eq!((minor(&one, "cash_minor"), asked(&store, &one)), (115_000, 115_000));
        ok(
            &store,
            "boss",
            "POST",
            &format!("/shipping/parcels/{}/cancel", id(&one)),
            Some(json!({})),
        )
        .await;
        drain(&store).await;
        assert_eq!(sums(&store.order_seen(&order).await), (0, 15_000, 115_000, 10_000));
        assert_eq!(counted(&store, "boss", &ship).await, (1, 10_000));
        let two = store.pack(&order).await;
        assert_eq!((minor(&two, "cash_minor"), asked(&store, &two)), (115_000, 115_000));
        // Nhân viên hạ phí còn 5.000: tổng 105.000, kiện báo hãng đang thu số cũ.
        let lower = json!({"shipping_fee_minor": 5_000});
        ok(&store, "boss", "POST", &format!("/orders/{}/lower-price", id(&order)), Some(lower))
            .await;
        drain(&store).await;
        assert_eq!(sums(&store.order_seen(&order).await), (0, 5_000, 105_000, 10_000));
        let seen = store.seen(&two).await;
        assert_eq!(
            (minor(&seen, "cash_minor"), &seen["problem"]),
            (105_000, &json!("shipping.cash_changed"))
        );
        let fixed = json!({"carrier_cash_minor": 105_000});
        let uri = format!("/shipping/parcels/{}", id(&two));
        assert_eq!(ok(&store, "boss", "PATCH", &uri, Some(fixed)).await["problem"], Value::Null);
        // Không giao được, hàng về kho: đơn đóng, lượt trả lại, kho đủ hàng.
        store.say(&two, json!({"status": "picked_up"})).await;
        store.say(&two, json!({"status": "returned", "restock": true})).await;
        drain(&store).await;
        let seen = store.order_seen(&order).await;
        assert_eq!(
            (&seen["status"], minor(&seen["amounts"], "paid_minor")),
            (&json!("cancelled"), 0)
        );
        pass(&store, Duration::from_mins(30)).await;
        assert_eq!(counted(&store, "boss", &ship).await, (0, 0));
        assert_eq!(store.stock_of(&pan).await, (9, 0));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Nhánh có chương trình giảm phí giao, đơn đang chờ hãng giao thì tách thành khách riêng, giao xong ở đó, rồi gộp về: tiền thu hộ đúng tổng sau giảm, và lượt khuyến mại đếm đúng ở mọi chặng.
#[tokio::test]
async fn tach_gop_giu_khoan_giam() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .module(promotions::module())
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "boss", boss())
            .publish_users()
            .build()
            .await
            .unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        born_earlier(&app).await;
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::plant(&acme).await;
        let a = tree.a.as_uuid();
        settle_in(&app, a).await;
        let house = json!({"code": "A", "name": "Kho A", "org_id": a});
        let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
        let pan = goods_at(&app, "CHAO", 100_000, Some(500), Some(a)).await;
        receive(&app, &house, &pan, 50).await;
        let sender = json!({"sender": {"name": "Kho A", "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "1"}});
        ok(&app, "boss", "PUT", &format!("/shipping/senders/{a}"), Some(sender)).await;
        let body = service_body(a, "Qua hãng", "carrier");
        let fake = id(&ok(&app, "boss", "POST", "/shipping/services", Some(body)).await);
        let uri = format!("/shipping/services/{fake}/tariffs");
        ok(&app, "boss", "POST", &uri, Some(flat(25_000))).await;
        let ship = runs(&app, a, "Bớt 40% phí giao", off_fee("40"), None).await;
        let hook = hook_of(&app, "boss").await;
        let mut sold = Vec::new();
        for key in ["1", "2"] {
            let order = order_at(&app, "boss", key, a, &fake, &[(&pan, 1)]).await;
            assert_eq!(sums(&order), (0, 15_000, 115_000, 10_000));
            let body = json!({"order_id": order["id"]});
            let parcel = ok(&app, "boss", "POST", "/shipping/parcels", Some(body)).await;
            sold.push((order, parcel));
        }
        assert_eq!(counted(&app, "boss", &ship).await, (2, 20_000));
        let north = app.split_tenant("acme", tree.a, "north", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        app.clock().set(at("2026-12-21T09:00:00Z"));
        // Kiện 1 giao xong, hãng còn báo tới địa chỉ của khách cũ. Đơn 2 huỷ ở khách mới.
        let said = json!([{"id": "1", "code": sold[0].1["tracking_code"], "status": "delivered", "at": "2026-12-21T08:00:00Z", "collected": 115_000}]);
        assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        let gone = json!({"cancelled_at_carrier": true});
        let uri = format!("/shipping/parcels/{}/cancel", id(&sold[1].1));
        ok(&app, "north", "POST", &uri, Some(gone)).await;
        let uri = format!("/orders/{}/cancel", id(&sold[1].0));
        ok(&app, "north", "POST", &uri, Some(json!({"reason": "buyer_asked"}))).await;
        drain(&app).await;
        let uri = format!("/orders/{}", id(&sold[0].0));
        let check = async |who: &str| {
            let seen = ok(&app, who, "GET", &uri, None).await;
            assert_eq!(sums(&seen), (0, 15_000, 115_000, 10_000));
            let paid = minor(&seen["amounts"], "paid_minor");
            assert_eq!((&seen["status"], paid), (&json!("delivered"), 115_000));
            assert_eq!(counted(&app, who, &ship).await, (1, 10_000));
        };
        check("north").await;
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        check("boss").await;
        // Sau khi gộp mới kiểm sổ: người kiểm của `audit_tenant` nhớ khách đầu tiên nó xem.
        assert_eq!(audit_tenant(&app, &acme).await, 2);
    })
    .await
    .unwrap();
}
