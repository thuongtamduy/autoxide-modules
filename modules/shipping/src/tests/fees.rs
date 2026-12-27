//! Biểu phí: vùng, cân nặng, thể tích, giá trị đơn, miễn phí, ngày hiệu lực, và người mua thấy đúng con số đó lúc đặt hàng.

use super::carrier::Mood;
use super::*;

/// Phí của từng cách giao cho `goods` tới địa chỉ này: tên → phí, hay lý do không có.
async fn quoted(
    app: &TestApp,
    org: Option<Uuid>,
    to: (&str, &str),
    goods: &[(&str, i64)],
    cost: i64,
) -> Value {
    let goods: Vec<Value> =
        goods.iter().map(|(id, count)| json!({"variant_id": id, "quantity": count})).collect();
    let (province, commune) = to;
    let filled = |code: &str| (!code.is_empty()).then(|| code.to_owned());
    let body = json!({"org_id": org, "province_code": filled(province), "commune_code": filled(commune), "goods": goods, "goods_minor": cost});
    let answer = ok(app, "reader", "POST", "/shipping/quote", Some(body)).await;
    let mut found = json!({});
    for one in answer["services"].as_array().unwrap() {
        let name = one["name"].as_str().unwrap();
        found[name] = if one["fee_minor"].is_null() {
            one["not_offered"].clone()
        } else {
            one["fee_minor"].clone()
        };
    }
    found
}

async fn zone(app: &TestApp, name: &str, areas: Value) -> String {
    let body = json!({"org_id": root(app).as_uuid(), "zone": {"name": name, "areas": areas}});
    id(&ok(app, "boss", "POST", "/shipping/zones", Some(body)).await)
}

async fn service(app: &TestApp, body: Value) -> String {
    let body = json!({"org_id": root(app).as_uuid(), "service": body});
    id(&ok(app, "boss", "POST", "/shipping/services", Some(body)).await)
}

/// Dòng nào không nêu số ngày thì là 1–3 ngày.
async fn tariff(app: &TestApp, service: &str, mut body: Value) -> Value {
    for rate in body["rates"].as_array_mut().unwrap() {
        if rate["max_days"].is_null() {
            (rate["min_days"], rate["max_days"]) = (json!(1), json!(3));
        }
    }
    ok(app, "boss", "POST", &format!("/shipping/services/{service}/tariffs"), Some(body)).await
}

const HANOI: (&str, &str) = ("01", "00004");
const SAIGON: (&str, &str) = ("79", "26734");

#[tokio::test]
async fn vung_ro_nhat_thang_truoc_can_nang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let inner = zone(&store, "Nội thành", json!([{"province_code": "01", "commune_code": "00004"}])).await;
        let hanoi = zone(&store, "Hà Nội", json!([{"province_code": "01"}])).await;
        let saigon = zone(&store, "Sài Gòn", json!([{"province_code": "79"}])).await;
        let made = service(&store, json!({"kind": "own", "name": "Theo vùng"})).await;
        let rates = json!([
            {"zone_id": inner, "fee_minor": 20_000}, {"zone_id": hanoi, "fee_minor": 30_000}, {"fee_minor": 50_000},
            {"zone_id": saigon, "fee_minor": 40_000, "up_to_grams": 1000},
        ]);
        tariff(&store, &made, json!({"rates": rates})).await;
        let fee = async |to, count| quoted(&store, None, to, &[(&pan, count)], 100_000).await["Theo vùng"].clone();
        assert_eq!(fee(HANOI, 1).await, 20_000);
        assert_eq!(fee(("01", ""), 1).await, 30_000, "biết tỉnh, chưa biết xã");
        assert_eq!(fee(SAIGON, 2).await, 40_000);
        assert_eq!(fee(SAIGON, 3).await, "too_heavy", "vùng có bảng riêng không rơi về giá chung");
        assert_eq!(fee(("", ""), 1).await, 50_000);
        // Bỏ dòng chung: nơi không có trong bảng là nơi không giao.
        store.app.clock().advance(Duration::from_mins(1));
        tariff(&store, &made, json!({"rates": [{"zone_id": inner, "fee_minor": 20_000}]})).await;
        assert_eq!(fee(SAIGON, 1).await, "not_served");
        assert_eq!(fee(("", ""), 1).await, "address_missing");
        // Sửa vùng là áp ngay; vùng đang dùng thì không xoá được.
        let uri = format!("/shipping/zones/{inner}");
        refused(&store, "boss", "DELETE", &uri, None, (409, "shipping.zone_in_use")).await;
        let wider = json!({"zone": {"name": "Nội thành", "areas": [{"province_code": "01", "commune_code": "00004"}, {"province_code": "79"}]}});
        ok(&store, "boss", "PUT", &uri, Some(wider)).await;
        assert_eq!(fee(SAIGON, 1).await, 20_000);
        let read = ok(&store, "reader", "GET", &uri, None).await;
        assert_eq!(read["areas"].as_array().unwrap().len(), 2);
        // Vùng không ai dùng thì xoá được.
        let uri = format!("/shipping/zones/{}", zone(&store, "Thừa", json!([{"province_code": "79"}])).await);
        ok(&store, "boss", "DELETE", &uri, None).await;
        refused(&store, "boss", "GET", &uri, None, (404, "shipping.zone_not_found")).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn can_nang_the_tich_gia_tri() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let body = json!({"kind": "physical", "translations": [{"locale": "vi", "name": "Gối", "unit": "cái"}],
            "variants": [{"sku": "GOI", "price": {"amount_minor": 50_000}, "weight_grams": 300, "length_mm": 600, "width_mm": 400, "height_mm": 200}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let pillow = id(&made["variants"][0]);
        let light = goods_at(&store, "NHE", 1_000, None, None).await;
        let made = service(&store, json!({"kind": "own", "name": "Kỹ", "max_weight_grams": 20_000, "max_length_mm": 1000, "max_goods_minor": 5_000_000})).await;
        let rates = json!([
            {"fee_minor": 15_000, "base_grams": 1000, "step_grams": 500, "step_fee_minor": 5_000, "free_from_minor": 2_000_000},
            {"fee_minor": 10_000, "from_goods_minor": 500_000, "free_from_minor": 2_000_000},
        ]);
        tariff(&store, &made, json!({"rates": rates, "volume_divisor": 6000})).await;
        let fee = async |goods: &[(&str, i64)], cost| quoted(&store, None, HANOI, goods, cost).await["Kỹ"].clone();
        assert_eq!(fee(&[(&pan, 2)], 200_000).await, 15_000, "đúng 1000 g");
        assert_eq!(fee(&[(&pan, 3)], 300_000).await, 20_000);
        assert_eq!(fee(&[(&pan, 2), (&pan, 2), (&light, 1)], 400_000).await, 25_000, "cộng dồn hai dòng cùng hàng");
        // 48 lít chia 6000 là 8 kg quy đổi: 15.000 + 14 × 5.000.
        assert_eq!(fee(&[(&pillow, 1)], 50_000).await, 85_000);
        assert_eq!(fee(&[(&pillow, 3)], 150_000).await, "too_heavy", "24 kg quy đổi");
        assert_eq!(fee(&[(&pan, 9)], 500_000).await, 10_000, "mốc tiền hàng cao hơn thắng");
        assert_eq!(fee(&[(&pan, 9)], 2_000_000).await, 0);
        assert_eq!(fee(&[(&pan, 9)], 5_000_001).await, "goods_too_valuable");
        // Hàng chưa có cân nặng thì nói ra, để người ta đi điền.
        let body = json!({"province_code": "01", "goods": [{"variant_id": light, "quantity": 1}, {"variant_id": pan, "quantity": 1}], "goods_minor": 1});
        let answer = ok(&store, "reader", "POST", "/shipping/quote", Some(body)).await;
        assert_eq!((&answer["variants_without_weight"], &answer["weight_grams"]), (&json!([light]), &json!(500)));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bang_phi_theo_ngay_hieu_luc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let uri = format!("/shipping/services/{}/tariffs", store.own);
        let before = store.order(&store.own, &pan).await;
        let coming = json!({"starts_at": "2026-12-22T00:00:00+07:00", "note": "Tết", "rates": [{"fee_minor": 45_000, "min_days": 1, "max_days": 3}]});
        let coming = ok(&store, "boss", "POST", &uri, Some(coming)).await;
        assert_eq!(coming["in_force"], false);
        let again = json!({"starts_at": "2026-12-22T00:00:00+07:00", "rates": [{"fee_minor": 1, "min_days": 1, "max_days": 3}]});
        refused(&store, "boss", "POST", &uri, Some(again), (409, "shipping.tariff_exists")).await;
        let fee = async || quoted(&store, None, HANOI, &[(&pan, 1)], 100_000).await["Giao tiêu chuẩn"].clone();
        assert_eq!(fee().await, 30_000);
        store.app.clock().set(at("2026-12-21T16:59:59Z"));
        assert_eq!(fee().await, 30_000);
        store.app.clock().set(at("2026-12-21T17:00:00Z"));
        assert_eq!(fee().await, 45_000);
        let (_, page) = call(&store, "reader", "GET", &uri, None).await;
        let flags: Vec<&Value> = page["data"].as_array().unwrap().iter().map(|one| &one["in_force"]).collect();
        assert_eq!(flags, [true, false]);
        // Bảng đã bắt đầu thì ở lại làm chứng; bảng chưa bắt đầu xoá được; không lập bảng lùi ngày.
        let started = format!("{uri}/{}", id(&coming));
        refused(&store, "boss", "DELETE", &started, None, (409, "shipping.tariff_started")).await;
        let later = json!({"starts_at": "2027-02-01T00:00:00Z", "rates": [{"fee_minor": 1, "min_days": 1, "max_days": 3}]});
        let later = ok(&store, "boss", "POST", &uri, Some(later)).await;
        ok(&store, "boss", "DELETE", &format!("{uri}/{}", id(&later)), None).await;
        refused(&store, "boss", "DELETE", &format!("{uri}/{}", id(&later)), None, (404, "shipping.tariff_not_found")).await;
        let past = json!({"starts_at": "2026-12-20T00:00:00Z", "rates": [{"fee_minor": 1, "min_days": 1, "max_days": 3}]});
        let answer = refused(&store, "boss", "POST", &uri, Some(past), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["starts_at:range"]);
        // Đơn cũ giữ phí cũ, đơn mới phí mới.
        assert_eq!(minor(&store.order_seen(&before).await["amounts"], "shipping_minor"), 30_000);
        let after = store.order(&store.own, &pan).await;
        assert_eq!(minor(&after["amounts"], "shipping_minor"), 45_000);
    })
    .await
    .unwrap();
}

/// Người mua thấy đúng các cách giao, phí, số ngày của module này, và đơn mang đúng phí đã thấy.
#[tokio::test]
async fn nguoi_mua_thay_dung_phi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let cart = ok(&store, "", "POST", "/orders/cart/lines", Some(json!({"variant_id": pan, "quantity": 1}))).await;
        let address = json!({"province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"});
        let ask = json!({"cart_key": cart["cart_key"], "address": address, "shipping_method": chosen(&store.fake)});
        let quote = ok(&store, "", "POST", "/orders/checkout/quote", Some(ask.clone())).await;
        let seen: Vec<Value> = quote["shipping_methods"].as_array().unwrap().iter()
            .map(|one| json!([one["name"], one["fee_minor"], one["pickup"], one["min_days"], one["max_days"]])).collect();
        let expected = json!([["Giao tiêu chuẩn", 30_000, false, 1, 3], ["Nhận tại cửa hàng", 0, true, 1, 3], ["Giao qua hãng", 25_000, false, 1, 3]]);
        assert_eq!(json!(seen), expected);
        assert_eq!((minor(&quote, "shipping_minor"), minor(&quote, "total_minor")), (25_000, 125_000));
        let body = json!({"checkout_key": "k1", "cart_key": cart["cart_key"], "expected_total_minor": 125_000, "name": "Ada Example", "email": "ada@example.com",
            "phone": "0912 345 678", "address": address, "shipping_method": chosen(&store.fake), "payment_method": "cod"});
        // Phí đổi đúng lúc bấm đặt: đơn không được lặng lẽ mang giá khác.
        store.app.clock().advance(Duration::from_mins(1));
        tariff(&store, &store.fake, flat(26_000)).await;
        let answer = refused(&store, "", "POST", "/orders/checkout", Some(body.clone()), (409, "orders.total_changed")).await;
        assert!(answer.to_string().contains("126"), "{answer}");
        let mut body = body;
        body["expected_total_minor"] = json!(126_000);
        let placed = ok(&store, "", "POST", "/orders/checkout", Some(body)).await;
        assert_eq!(minor(&store.order_seen(&placed["order"]).await["amounts"], "shipping_minor"), 26_000);
    })
    .await
    .unwrap();
}

/// Cửa hàng chưa lập cách giao nào ở đây thì bảng phí cũ của `orders` vẫn dùng; lập cách đầu tiên rồi thì chỉ còn ở đây, kể cả khi tắt hết.
#[tokio::test]
async fn bang_phi_cu_cua_orders() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).build().await.unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let org = root(&app).as_uuid();
        let old = json!({"org_id": org, "method": {"name": "Bảng cũ", "fee_minor": 12_000}});
        ok(&app, "boss", "POST", "/orders/shipping-methods", Some(old)).await;
        let pan = goods_at(&app, "CHAO", 100_000, Some(500), None).await;
        let house = json!({"code": "K1", "name": "Kho 1", "org_id": org});
        let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
        receive(&app, &house, &pan, 9).await;
        let cart = ok(&app, "", "POST", "/orders/cart/lines", Some(json!({"variant_id": pan, "quantity": 1}))).await;
        let names = async || {
            let ask = json!({"cart_key": cart["cart_key"], "address": {"province_code": "01", "commune_code": "00004", "line": "1"}});
            let quote = ok(&app, "", "POST", "/orders/checkout/quote", Some(ask)).await;
            let all = quote["shipping_methods"].as_array().unwrap().iter();
            all.map(|one| text(&one["name"])).collect::<Vec<_>>()
        };
        assert_eq!(names().await, ["Bảng cũ"]);
        let made = service(&app, json!({"kind": "own", "name": "Bảng mới"})).await;
        assert_eq!(names().await, Vec::<String>::new(), "chưa có bảng phí thì chưa bán được bằng cách này");
        tariff(&app, &made, flat(1_000)).await;
        assert_eq!(names().await, ["Bảng mới"]);
        let off = json!({"active": false});
        ok(&app, "boss", "PUT", &format!("/shipping/services/{made}/units/{org}"), Some(off)).await;
        assert_eq!(names().await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Hỏi phí của hãng mỗi lần: hãng im, hãng không tới nơi đó, thì cách này biến mất còn cách khác vẫn bán.
#[tokio::test]
async fn phi_hoi_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let live =
            json!({"kind": "carrier", "name": "Hãng báo giá", "carrier": "fake", "live_fee": true});
        service(&store, live).await;
        let fee = async |to| {
            quoted(&store, None, to, &[(&pan, 1)], 100_000).await["Hãng báo giá"].clone()
        };
        assert_eq!(fee(HANOI).await, 20_000);
        assert_eq!(fee(SAIGON).await, "not_served");
        assert_eq!(fee(("", "")).await, "address_missing");
        for mood in [Mood::Down, Mood::Refuses] {
            store.carrier().set(mood);
            assert_eq!(fee(HANOI).await, "carrier_unavailable");
        }
        store.carrier().set(Mood::Kind);
        store.carrier().0.lock().unwrap().fee = Some(-1);
        assert_eq!(fee(HANOI).await, "carrier_unavailable", "phí âm là lỗi của bộ nối");
        assert_eq!(quoted(&store, None, HANOI, &[(&pan, 1)], 1).await["Giao tiêu chuẩn"], 30_000);
    })
    .await
    .unwrap();
}

/// Mỗi đơn vị tự bật tắt cách giao của nút trên; nút dưới không nói gì thì theo nút gần nhất.
#[tokio::test]
async fn bat_tat_theo_don_vi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let tenant = store.default_tenant();
        let tree = Tree::plant(&tenant).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let fee = async |org: OrgId| {
            quoted(&store, Some(org.as_uuid()), HANOI, &[(&pan, 1)], 1).await["Giao tiêu chuẩn"].clone()
        };
        let switch = async |org: OrgId, active: Value| {
            let uri = format!("/shipping/services/{}/units/{}", store.own, org.as_uuid());
            ok(&store, "boss", "PUT", &uri, Some(json!({"active": active}))).await;
        };
        switch(tree.a, json!(false)).await;
        assert_eq!((fee(tree.a).await, fee(tree.b).await), (Value::Null, json!(30_000)));
        assert_eq!(fee(tree.a1).await, Value::Null);
        switch(tree.a1, json!(true)).await;
        assert_eq!((fee(tree.a).await, fee(tree.a1).await), (Value::Null, json!(30_000)));
        let seen = ok(&store, "reader", "GET", &format!("/shipping/services/{}", store.own), None).await;
        assert_eq!(seen["units"].as_array().unwrap().len(), 2);
        switch(tree.a1, Value::Null).await;
        assert_eq!(fee(tree.a1).await, Value::Null);
        switch(tree.a, Value::Null).await;
        assert_eq!(fee(tree.a1).await, 30_000);
        // Cách giao của nhánh A thì nhánh B không có, cũng không bật được.
        let own = json!({"org_id": tree.a.as_uuid(), "service": {"kind": "own", "name": "Riêng A"}});
        let own = id(&ok(&store, "boss", "POST", "/shipping/services", Some(own)).await);
        let uri = format!("/shipping/services/{own}/units/{}", tree.b.as_uuid());
        let body = Some(json!({"active": true}));
        refused(&store, "boss", "PUT", &uri, body, (404, "shipping.service_not_found")).await;
        // Vùng của nhánh A không dùng được cho cách giao ở gốc.
        let zone = json!({"org_id": tree.a.as_uuid(), "zone": {"name": "A", "areas": [{"province_code": "01"}]}});
        let zone = id(&ok(&store, "boss", "POST", "/shipping/zones", Some(zone)).await);
        let body = json!({"rates": [{"zone_id": zone, "fee_minor": 1, "min_days": 1, "max_days": 3}]});
        let uri = format!("/shipping/services/{}/tariffs", store.own);
        let answer = refused(&store, "boss", "POST", &uri, Some(body.clone()), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["rates.0.zone_id:not_found"]);
        ok(&store, "boss", "POST", &format!("/shipping/services/{own}/tariffs"), Some(body)).await;
    })
    .await
    .unwrap();
}
