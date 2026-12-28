//! Tiền và hạn mức của luật qua đơn hàng thật: những chỗ từng tính sai, và những chỗ dễ sai.
use super::*;

pub(super) async fn category(store: &Store, name: &str) -> String {
    let body = json!({"translations": [{"locale": "vi", "name": name}]});
    id(&ok(store, "boss", "POST", "/catalog/categories", Some(body)).await)
}

/// Lan thuộc nhóm có bảng giá riêng; trả ID bảng giá.
pub(super) async fn group_prices(store: &Store) -> String {
    let at_root = root(store).as_uuid();
    let list = json!({"name": "Si", "org_id": at_root});
    let list = id(&ok(store, "boss", "POST", "/catalog/price-lists", Some(list)).await);
    let group = json!({"name": "Si", "price_list_id": list, "org_id": at_root});
    let group = ok(store, "boss", "POST", "/customers/groups", Some(group)).await;
    let me = json!({"name": "Lan Example", "email": "lan@example.com", "phone": "0912345678"});
    let me = ok(store, "lan", "PATCH", "/customers/me", Some(me)).await;
    let uri = format!("/customers/groups/{}/members", id(&group));
    ok(store, "boss", "POST", &uri, Some(json!({"add": [me["id"]]}))).await;
    list
}

/// Giá TẠM THỜI của bảng giá (200.000 -> 100.000) rồi giảm 50%: người mua trả 50.000, là 25% giá ngay trước đợt giảm.
#[tokio::test]
async fn gia_tam_thoi_cua_bang_gia() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 210_000).await;
        let list = group_prices(&store).await;
        let price = json!({"price_list_id": list, "items": [{"variant_id": pan, "amount_minor": 200_000}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(price)).await;
        store.clock().advance(Duration::from_mins(5));
        drain(&store).await;
        store.runs(json!({"benefit": {"percent": "50"}, "with_price_lists": true})).await;
        store.fills("lan", &[(&pan, 1)]).await;
        let normal = store.quote("lan", None, json!({})).await;
        assert_eq!((minor(&normal, "goods_minor"), minor(&normal, "discount_minor")), (200_000, 100_000));
        let price = json!({"price_list_id": list, "ends_at": "2026-08-25T00:00:00Z", "items": [{"variant_id": pan, "amount_minor": 100_000}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(price)).await;
        store.clock().advance(Duration::from_mins(5));
        drain(&store).await;
        let seen = store.quote("lan", None, json!({})).await;
        let pays = minor(&seen, "goods_minor") - minor(&seen, "discount_minor");
        assert!(pays >= 100_000, "block: giá ngay trước 200.000, trần 50% là 100.000, người mua trả {pays}; {}", seen["discounts"]);
    })
    .await
    .unwrap();
}

/// Đợt giảm giá hẹn giờ của `catalog` vừa bắt đầu mà job chưa ghi sổ: `compare_at` rỗng.
#[tokio::test]
async fn gia_tam_thoi_chua_ghi_so() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 200_000).await;
        store.runs(json!({"benefit": {"percent": "50"}})).await;
        let price = json!({"org_id": root(&store).as_uuid(), "starts_at": "2026-08-21T00:00:00Z", "ends_at": "2026-08-25T00:00:00Z", "items": [{"variant_id": pan, "amount_minor": 100_000}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(price)).await;
        store.clock().set(at("2026-08-21T00:00:30Z"));
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let of = async || {
            let seen = store.quote("", Some(&cart), json!({})).await;
            minor(&seen, "goods_minor") - minor(&seen, "discount_minor")
        };
        let early = of().await;
        let order = store.checks_out("", Some(&cart), json!({})).await;
        drain(&store).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let seen = store.quote("", Some(&cart), json!({})).await;
        let late = minor(&seen, "goods_minor") - minor(&seen, "discount_minor");
        assert_eq!((early, late), (100_000, 100_000), "đơn đã đặt trước khi job chạy: {}", order["amounts"]);
    })
    .await
    .unwrap();
}

/// "Mua A, B giảm 90%" vẫn thu tiền của B: là bán B dưới giá trước đó, không phải tặng, nên không bật được. Tới 50% thì được.
#[tokio::test]
async fn mua_a_giam_chin_muoi_phan_tram_b() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, b) = (store.goods("A", 1_000_000).await, store.goods("B", 100_000).await);
        let gift = |percent: &str| json!({"title": "Mua A, giảm B", "include": [{"kind": "variant", "id": a}], "gifts": [{"kind": "variant", "id": b}],
            "benefit": {"kind": "buy_get", "percent": percent, "buy_quantity": 1, "get_quantity": 1}});
        let made = store.drafts(gift("90")).await;
        let (status, answer) = call(&store, "boss", "POST", &format!("/promotions/programs/{made}/activate"), None).await;
        assert_eq!((status.as_u16(), &answer["errors"][0]["code"]), (409, &json!("above_legal_limit")), "{answer}");
        store.runs(gift("50")).await;
        let order = store.guest_buys(&[(&a, 1), (&b, 1)], json!({})).await;
        assert_eq!(minor(&store.seen(&order).await["amounts"], "discount_minor"), 50_000);
    })
    .await
    .unwrap();
}

/// Giảm 50% cả đơn hàng nhắm đích danh, cộng "món thứ hai nửa giá": cả hai đều là giảm giá.
#[tokio::test]
async fn nam_muoi_phan_tram_cong_mon_thu_hai_nua_gia() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        let only = json!([{"kind": "variant", "id": a}]);
        store.runs(json!({"title": "Giảm 50%", "priority": 1, "include": only, "benefit": {"percent": "50"}})).await;
        store.runs(json!({"title": "Món thứ hai nửa giá", "priority": 2, "include": only,
            "benefit": {"kind": "buy_get", "percent": "50", "buy_quantity": 1, "get_quantity": 1}})).await;
        let order = store.guest_buys(&[(&a, 2)], json!({})).await;
        let seen = store.seen(&order).await;
        let off = minor(&seen["amounts"], "discount_minor");
        assert!(off <= 100_000, "hai món 200.000 được giảm {off}: {}", seen["discounts"]);
    })
    .await
    .unwrap();
}

/// Lời khai "mọi hàng là thực phẩm tươi sống" còn nguyên sau khi đổi chương trình sang hàng khác.
#[tokio::test]
async fn loi_khai_con_nguyen_sau_khi_doi_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (fish, pan) = (store.goods("CA", 100_000).await, store.goods("CHAO", 100_000).await);
        let deep = |variant: &str| json!({"include": [{"kind": "variant", "id": variant}], "benefit": {"percent": "80"}});
        let body = Some(json!({"program": plan(deep(&fish))}));
        let made = id(&ok(&store, "boss", "POST", "/promotions/programs", body).await);
        let uri = format!("/promotions/programs/{made}");
        ok(&store, "boss", "PUT", &format!("{uri}/legal"), Some(json!({"exemption": "fresh_food"}))).await;
        let body = Some(json!({"program": plan(deep(&pan))}));
        let changed = ok(&store, "boss", "PUT", &uri, body).await;
        let (status, answer) = call(&store, "boss", "POST", &format!("{uri}/activate"), None).await;
        let seen = store.tries(&[(&pan, 1)], json!({})).await;
        assert_eq!(changed["legal"]["exemption"], "none", "bật: {status} {}; giảm {}", answer["code"], seen["discount_minor"]);
    })
    .await
    .unwrap();
}

/// Hàng cấm trong combo, trong danh mục con, làm quà, và phí giao.
#[tokio::test]
async fn hang_cam_moi_duong() {
    TestDatabase::run(async |test| {
        let app = with_module(depended(TestApp::builder(test)));
        let store = stock_up(people(app).build().await.unwrap()).await;
        let drinks = category(&store, "Ruou").await;
        let sub = json!({"parent_id": drinks, "translations": [{"locale": "vi", "name": "Vang"}]});
        let sub = id(&ok(&store, "boss", "POST", "/catalog/categories", Some(sub)).await);
        ok(&store, "boss", "PUT", &format!("/catalog/categories/{drinks}/rule-groups"), Some(json!({"groups": ["label-07"]}))).await;
        let make = async |sku: &str, more: Value| {
            let mut body = json!({"kind": "physical", "translations": [{"locale": "vi", "name": sku}], "variants": [{"sku": sku, "price": {"amount_minor": 100_000}}]});
            merge(&mut body, more);
            let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
            (id(&made), id(&made["variants"][0]))
        };
        let (_, wine) = make("VANG", json!({"category_ids": [sub]})).await;
        let (_, cup) = make("COC", json!({})).await;
        let (set, set_v) = make("BO", json!({"kind": "bundle"})).await;
        let slot = format!("/catalog/products/{set}/variants/{set_v}/components");
        ok(&store, "boss", "PUT", &slot, Some(json!({"components": [{"variant_id": wine, "quantity": 1}, {"variant_id": cup, "quantity": 1}]}))).await;
        let service = service(&store);
        let day = crate::service::day_of(Timestamp::now());
        let ids = [uuid(&wine), uuid(&cup), uuid(&set_v)];
        let banned = service.not_promotable(&store.default_tenant(), ids, &[], day).await.unwrap();
        assert!(banned.contains(&uuid(&wine)) && banned.contains(&uuid(&set_v)) && !banned.contains(&uuid(&cup)), "{banned:?}");
        // Nêu combo có rượu, hay rượu làm quà: không bật được.
        for change in [json!({"include": [{"kind": "variant", "id": set_v}]}),
            json!({"include": [{"kind": "variant", "id": cup}], "gifts": [{"kind": "variant", "id": wine}], "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}})] {
            let made = id(&ok(&store, "boss", "POST", "/promotions/programs", Some(json!({"program": plan(change)}))).await);
            let (status, answer) = call(&store, "boss", "POST", &format!("/promotions/programs/{made}/activate"), None).await;
            assert_eq!((status.as_u16(), problems(&answer)), (409, vec!["program:goods_not_promotable".to_owned()]));
        }
    })
    .await
    .unwrap();
}

/// Thêm chương trình "không dùng chung" bớt 11.000 làm mất miễn phí giao 30.000.
#[tokio::test]
async fn khong_dung_chung_lam_mat_phi_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        store.runs(json!({"title": "Miễn phí giao", "benefit": {"kind": "shipping_percent", "percent": "100"}})).await;
        let cart = store.guest_cart(&[(&a, 1)]).await;
        let before = minor(&store.quote("", Some(&cart), json!({})).await, "total_minor");
        store.runs(json!({"title": "Bớt 1.000", "exclusive": true, "benefit": {"kind": "amount", "percent": null, "amount_minor": 1_000}})).await;
        let seen = store.quote("", Some(&cart), json!({})).await;
        let after = minor(&seen, "total_minor");
        assert!(after <= before, "trước {before}, thêm một khuyến mại thì thành {after}: {}", seen["discounts"]);
    })
    .await
    .unwrap();
}

/// "Không dùng chung", nhóm loại trừ: chỉ giữa các khoản trên tiền hàng. Khai cho khoản giảm phí giao là lỗi, không phải lời hứa bị lờ đi.
#[tokio::test]
async fn loai_tru_khong_danh_cho_phi_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let free = json!({"kind": "shipping_percent", "percent": "100"});
        for more in [json!({"exclusion_group": "he"}), json!({"exclusive": true})] {
            let mut body = plan(json!({"benefit": free}));
            merge(&mut body, more.clone());
            let (status, answer) = call(
                &store,
                "boss",
                "POST",
                "/promotions/programs",
                Some(json!({"org_id": root(&store).as_uuid(), "program": body})),
            )
            .await;
            assert_eq!(
                (status.as_u16(), &answer["errors"][0]["code"]),
                (422, &json!("not_used")),
                "{more}: {answer}"
            );
        }
    })
    .await
    .unwrap();
}

/// Nhân viên giảm tay, hạ phí giao sau khi phí đã được giảm một phần, rồi trả hàng: không hoàn quá số đã trả, tổng khớp.
#[tokio::test]
async fn ha_tien_sau_khuyen_mai_roi_tra_het() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, b) = (store.goods("A", 33_333).await, store.goods_with("B", 77_777, json!({"tax_category": "vat.standard"})).await.1);
        store.runs(json!({"benefit": {"percent": "12.34"}})).await;
        store.runs(json!({"title": "Mua 2 A tặng B", "include": [{"kind": "variant", "id": a}], "gifts": [{"kind": "variant", "id": b}], "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}})).await;
        store.runs(json!({"title": "Bớt phí", "benefit": {"kind": "shipping_amount", "percent": null, "amount_minor": 12_345}})).await;
        let order = store.guest_buys(&[(&a, 5), (&b, 3)], json!({})).await;
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "shipping_minor"), 30_000 - 12_345);
        let uri = format!("/orders/{}/lower-price", id(&order));
        let less = json!({"discount": {"percent": "7.77", "label": "x"}, "shipping_fee_minor": 10_001});
        ok(&store, "boss", "POST", &uri, Some(less)).await;
        let seen = store.seen(&order).await;
        let total = minor(&seen["amounts"], "total_minor");
        assert_eq!(minor(&seen["amounts"], "shipping_minor"), 10_001);
        let of_lines: i64 = seen["lines"].as_array().unwrap().iter().map(|one| minor(one, "total_minor")).sum();
        assert_eq!(of_lines + 10_001, total);
        let on_goods: i64 = seen["discounts"].as_array().unwrap().iter().filter(|one| one["on_shipping"] == false).map(|one| minor(one, "amount_minor")).sum();
        assert_eq!(on_goods, minor(&seen["amounts"], "discount_minor"));
        for step in ["confirm", "ship", "deliver"] {
            store.step(&order, step).await;
        }
        let mut back = 0;
        for (key, line) in seen["lines"].as_array().unwrap().iter().enumerate() {
            let part = &line["parts"][0];
            for one in 0..minor(part, "quantity") {
                let body = json!({"order_id": seen["id"], "key": format!("{key}-{one}"), "reason": "defective", "lines": [{"part_id": part["id"], "quantity": 1}]});
                let made = id(&ok(&store, "boss", "POST", "/orders/returns", Some(body)).await);
                let last = key == 1 && one == minor(part, "quantity") - 1;
                let got = ok(&store, "boss", "POST", &format!("/orders/returns/{made}/receive"), Some(json!({"refund_shipping": last}))).await;
                back += minor(&got, "total_minor");
            }
        }
        let seen = store.seen(&order).await;
        assert_eq!((minor(&seen["amounts"], "returned_minor")), total, "{back} {}", seen["amounts"]);
        audit_tenant(&store.default_tenant()).await;
    })
    .await
    .unwrap();
}

/// Đơn 0 đồng, giá 0, số rất lớn.
#[tokio::test]
async fn so_khong_va_so_rat_lon() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (free, dear) =
            (store.goods("KHONG", 0).await, store.goods("DAT", 900_000_000_000_000).await);
        store.runs(json!({"benefit": {"percent": "49.99"}})).await;
        let order = store.guest_buys(&[(&free, 2)], json!({"shipping_method": store.pickup})).await;
        assert_eq!(minor(&store.seen(&order).await["amounts"], "total_minor"), 0);
        let cart = store.guest_cart(&[(&dear, 1), (&free, 1)]).await;
        let seen = store.quote("", Some(&cart), json!({})).await;
        assert_eq!(minor(&seen, "discount_minor"), 449_910_000_000_000);
        let order = store.checks_out("", Some(&cart), json!({})).await;
        assert_eq!(
            minor(&store.seen(&order).await["amounts"], "discount_minor"),
            449_910_000_000_000
        );
        // Khuyến mại tập trung 100%: đơn 0 đồng đặt được.
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hàng được giảm hết tiền trong đợt khuyến mại tập trung: đơn 0 đồng đặt được. Hàng đã về 0 đồng thì không phải hàng mua, nên không làm ra miễn phí giao.
#[tokio::test]
async fn giam_mot_tram_phan_tram() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_001).await;
        store.clock().set(at("2027-01-10T03:00:00Z"));
        for benefit in [json!({"percent": "100"}), json!({"kind": "shipping_percent", "percent": "100"})] {
            let body = json!({"program": plan(json!({"benefit": benefit, "starts_at": "2027-01-08T00:00:00Z", "ends_at": "2027-01-20T00:00:00Z"}))});
            let made = id(&ok(&store, "boss", "POST", "/promotions/programs", Some(body)).await);
            ok(&store, "boss", "PUT", &format!("/promotions/programs/{made}/legal"), Some(json!({"exemption": "concentrated_period"}))).await;
            ok(&store, "boss", "POST", &format!("/promotions/programs/{made}/activate"), None).await;
        }
        for (way, total) in [(store.pickup.clone(), (0, 0)), (store.delivery.clone(), (30_000, 2_727))] {
            let order = store.guest_buys(&[(&a, 3)], json!({"shipping_method": way})).await;
            let seen = store.seen(&order).await;
            assert_eq!((minor(&seen["amounts"], "total_minor"), minor(&seen["amounts"], "tax_minor")), total, "{}", seen["amounts"]);
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mã phí giao với nhận tại cửa hàng: xem trước nói rõ, đặt thật là lỗi; chưa chọn cách giao thì chưa nói gì.
#[tokio::test]
async fn ma_phi_giao_khong_co_phi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        store.runs_with_code("SHIP", json!({"benefit": {"kind": "shipping_amount", "percent": null, "amount_minor": 15_000}}), json!({})).await;
        let cart = store.guest_cart(&[(&a, 1)]).await;
        let unset = store.quote("", Some(&cart), json!({"shipping_method": null, "discount_codes": ["SHIP"]})).await;
        assert_eq!(unset["refused_codes"], json!([]), "{unset}");
        let pickup = store.quote("", Some(&cart), json!({"shipping_method": store.pickup, "discount_codes": ["SHIP"]})).await;
        assert_eq!(pickup["refused_codes"][0]["reason"], "no_delivery_fee", "{pickup}");
        let there = store.quote("", Some(&cart), json!({"discount_codes": ["ship"]})).await;
        assert_eq!((minor(&there, "total_minor"), minor(&there, "shipping_minor")), (115_000, 15_000));
        let mut order = store.order("k1", 100_000);
        merge(&mut order, json!({"cart_key": cart, "shipping_method": store.pickup, "discount_codes": ["SHIP"]}));
        refused(&store, "", "POST", "/orders/checkout", Some(order), (409, "promotions.code_not_usable")).await;
        store.checks_out("", Some(&cart), typed(&["SHIP"])).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mua 2 tặng 1 cùng giảm 50% cả đơn; thứ tự khác nhau thì hạn mức khác nhau.
#[tokio::test]
async fn qua_va_giam_gia_theo_thu_tu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        let only = json!([{"kind": "variant", "id": a}]);
        let gift = |priority: i32| json!({"title": "Mua 2 tặng 1", "priority": priority, "include": only, "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}});
        store.runs(json!({"title": "50%", "priority": 100, "include": only, "benefit": {"percent": "50"}})).await;
        let mut paid = Vec::new();
        for priority in [1, 200] {
            let made = store.runs(gift(priority)).await;
            let cart = store.guest_cart(&[(&a, 3)]).await;
            let seen = store.quote("", Some(&cart), json!({})).await;
            paid.push((300_000 - minor(&seen, "discount_minor"), seen["discounts"].clone()));
            ok(&store, "boss", "POST", &format!("/promotions/programs/{made}/end"), Some(json!({"reason": "other"}))).await;
        }
        assert_eq!(paid[0].0, paid[1].0, "{paid:#?}");
    })
    .await
    .unwrap();
}

/// Mua 1 A tặng 1 B cùng giá, một bộ mỗi đơn: hạn mức tính trên MỘT đơn vị hàng mua (Điều 3 khoản 1), không phải trên cả năm cái A.
#[tokio::test]
async fn qua_tinh_tren_mot_don_vi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (a, b) = (store.goods("A", 100_000).await, store.goods("B", 100_000).await);
        let gift = json!({"title": "Mua 1 A tặng 1 B", "include": [{"kind": "variant", "id": a}], "gifts": [{"kind": "variant", "id": b}],
            "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1, "max_sets": 1}});
        store.runs(gift).await;
        let of = async |count: i64| minor(&store.tries(&[(&a, count), (&b, 1)], json!({})).await, "discount_minor");
        assert_eq!((of(1).await, of(2).await, of(5).await), (50_000, 50_000, 50_000));
    })
    .await
    .unwrap();
}

/// `catalog` không theo gói luật nào thì hàng thuộc nhóm nào vẫn phải nói ra: khuyến mại theo gói của nó và không được giảm giá rượu.
#[tokio::test]
async fn catalog_tat_goi_luat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let drinks = category(&store, "Ruou").await;
        let (status, answer) = call(
            &store,
            "boss",
            "PUT",
            &format!("/catalog/categories/{drinks}/rule-groups"),
            Some(json!({"groups": ["label-07"]})),
        )
        .await;
        let (_, wine) = store.goods_with("VANG", 100_000, json!({"category_ids": [drinks]})).await;
        store.runs(json!({"include": [{"kind": "category", "id": drinks}]})).await;
        let off = minor(&store.tries(&[(&wine, 1)], json!({})).await, "discount_minor");
        assert_eq!(off, 0, "gán nhóm: {status} {}", answer["code"]);
    })
    .await
    .unwrap();
}

/// Bán bằng USD: phần trăm trên xu, câu giải thích hai thứ tiếng, ảnh chụp không đổi khi chương trình đổi.
#[tokio::test]
async fn usd_va_anh_chup() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        ok(&store, "boss", "PUT", "/kernel/settings/catalog.currency", Some(json!({"value": "USD"}))).await;
        let (a, b) = (store.goods("A", 1_999).await, store.goods("B", 333).await);
        let pickup = json!({"org_id": root(&store).as_uuid(), "method": {"name": "Pickup", "fee_minor": 0, "pickup": true}});
        let pickup = id(&ok(&store, "boss", "POST", "/orders/shipping-methods", Some(pickup)).await);
        let program = store.runs(json!({"title_en": "Seven and a half", "benefit": {"percent": "7.5"}})).await;
        let cart = store.guest_cart(&[(&a, 3), (&b, 1)]).await;
        let seen = store.quote("", Some(&cart), json!({"shipping_method": pickup, "locale": "en"})).await;
        // 63,30 USD × 7,5% = 4,7475 → 4,75.
        assert_eq!((minor(&seen, "goods_minor"), minor(&seen, "discount_minor")), (6_330, 475));
        assert_eq!((&seen["discounts"][0]["label"], &seen["discounts"][0]["explanation"]), (&json!("Seven and a half"), &json!("7.5% off USD 63.30 of goods it applies to: USD 4.75 less")), "{seen}");
        let order = store.checks_out("", Some(&cart), json!({"shipping_method": pickup, "locale": "en"})).await;
        let before = store.seen(&order).await;
        assert_eq!(before["discounts"][0]["label"], "Seven and a half", "{}", before["discounts"]);
        let uri = format!("/promotions/programs/{program}");
        ok(&store, "boss", "POST", &format!("{uri}/pause"), Some(json!({"reason": "other"}))).await;
        ok(&store, "boss", "PUT", &uri, Some(json!({"program": plan(json!({"title": "Khác", "title_en": "Other", "benefit": {"percent": "1"}}))}))).await;
        ok(&store, "boss", "POST", &format!("{uri}/end"), Some(json!({"reason": "other"}))).await;
        drain(&store).await;
        let after = store.seen(&order).await;
        assert_eq!((&before["discounts"], &before["amounts"]), (&after["discounts"], &after["amounts"]));
        audit_tenant(&store.default_tenant()).await;
    })
    .await
    .unwrap();
}

/// Nhân viên đặt hộ: khuyến mại, mã, giảm tay, phí tay cùng lúc.
#[tokio::test]
async fn nhan_vien_dat_ho() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 99_999).await;
        store.runs(json!({"benefit": {"percent": "33.33"}})).await;
        store.runs(json!({"title": "Nửa phí", "benefit": {"kind": "shipping_percent", "percent": "50"}})).await;
        let body = json!({"org_id": root(&store).as_uuid(), "key": "nv1", "name": "Ada Example", "phone": "0912 345 678",
            "lines": [{"variant_id": a, "quantity": 3}], "address": {"province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"},
            "payment_method": "cod", "shipping_fee_minor": 11_111, "discount": {"percent": "10", "label": "khách quen"}});
        let (status, made) = call(&store, "boss", "POST", "/orders", Some(body)).await;
        assert!(status.is_success(), "{made}");
        let seen = store.seen(&made["data"]).await;
        // 299.997: 33,33% = 99.989,0001 → 99.989; còn 200.008, 10% = 20.000,8 → 20.001; phí 11.111, nửa = 5.555,5 → 5.556.
        assert_eq!((minor(&seen["amounts"], "discount_minor"), minor(&seen["amounts"], "shipping_minor"), minor(&seen["amounts"], "total_minor")), (119_990, 5_555, 185_562), "{}", seen["discounts"]);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hai đợt giảm giá của `catalog` nối nhau (200.000 -> 120.000 tới 22/8, rồi 110.000), khuyến mại 50% chạy suốt từ trước.
#[tokio::test]
async fn hai_dot_giam_gia_noi_nhau() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 200_000).await;
        store.runs(json!({"benefit": {"percent": "50"}})).await;
        store.clock().advance(Duration::from_mins(5));
        for (price, from, end) in [(120_000, "2026-08-21T00:00:00Z", "2026-08-22T00:00:00Z"), (110_000, "2026-08-22T00:00:00Z", "2026-08-25T00:00:00Z")] {
            let sale = json!({"org_id": root(&store).as_uuid(), "starts_at": from, "ends_at": end, "items": [{"variant_id": pan, "amount_minor": price}]});
            ok(&store, "boss", "POST", "/catalog/price-changes", Some(sale)).await;
        }
        let mut paid = Vec::new();
        for now in ["2026-08-20T10:00:00Z", "2026-08-21T10:00:00Z", "2026-08-22T10:00:00Z"] {
            store.clock().set(at(now));
            drain(&store).await;
            paid.push(minor(&store.tries(&[(&pan, 1)], json!({})).await, "total_minor"));
        }
        assert_eq!(paid, [100_000, 100_000, 100_000]);
    })
    .await
    .unwrap();
}

/// Cửa hàng A từng có giá riêng 180.000, nay dừng; đợt giảm của gốc (200.000 -> 100.000) vẫn chạy. `catalog` bỏ giá gạch ở A nên trần luật mất mốc.
#[tokio::test]
async fn gia_gach_bi_bo_o_cua_hang() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("boss", BOSS, &everything()).build().await.unwrap();
        app.clock().set(at(OPENING));
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        for org in [tree.root, tree.a, tree.b, tree.a1] {
            settle_in(&app, org.as_uuid(), json!({})).await;
        }
        let (_, pan) = goods_at(&app, "CHAO", 200_000, Some(tree.root), json!({})).await;
        runs_at(&app, tree.root.as_uuid(), json!({"benefit": {"percent": "50"}})).await;
        app.clock().advance(Duration::from_mins(5));
        let own = json!({"org_id": tree.a.as_uuid(), "items": [{"variant_id": pan, "amount_minor": 180_000}]});
        let own = ok(&app, "boss", "POST", "/catalog/price-changes", Some(own)).await;
        let plan = own["changes"][0]["plan"]["id"].clone();
        app.clock().advance(Duration::from_mins(5));
        let sale = json!({"org_id": tree.root.as_uuid(), "ends_at": "2026-08-30T00:00:00Z", "items": [{"variant_id": pan, "amount_minor": 100_000}]});
        ok(&app, "boss", "POST", "/catalog/price-changes", Some(sale)).await;
        app.clock().advance(Duration::from_mins(5));
        drain(&app).await;
        let of = async |org: OrgId| {
            let body = json!({"org_id": org.as_uuid(), "lines": [{"variant_id": pan, "quantity": 1}]});
            let seen = ok(&app, "boss", "POST", "/promotions/evaluate", Some(body)).await;
            (minor(&seen["lines"][0], "normal_minor"), minor(&seen, "total_minor"))
        };
        let before = of(tree.a).await;
        ok(&app, "boss", "POST", "/catalog/price-plans/stop", Some(json!({"ids": [plan]}))).await;
        app.clock().advance(Duration::from_mins(5));
        drain(&app).await;
        let (here, whole) = (of(tree.a).await, of(tree.root).await);
        assert!(here.1 >= 90_000, "ở A, có giá riêng 180.000: {before:?}; dừng giá riêng: {here:?}; ở gốc: {whole:?}");
    })
    .await
    .unwrap();
}

/// Cùng nhóm loại trừ, tự áp dụng: khoản không dùng chung 9.000 đẩy bạn cùng nhóm 8.000 ra, rồi thắng khoản 5.000.
#[tokio::test]
async fn nhom_va_khong_dung_chung_tren_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let a = store.goods("A", 100_000).await;
        let off = |amount: i64| json!({"kind": "amount", "percent": null, "amount_minor": amount});
        store.runs(json!({"title": "8.000", "exclusion_group": "g", "benefit": off(8_000)})).await;
        store.runs(json!({"title": "5.000", "benefit": off(5_000)})).await;
        let before = minor(&store.tries(&[(&a, 1)], json!({})).await, "discount_minor");
        store.runs(json!({"title": "9.000", "exclusion_group": "g", "exclusive": true, "benefit": off(9_000)})).await;
        let order = store.guest_buys(&[(&a, 1)], json!({})).await;
        let after = minor(&store.seen(&order).await["amounts"], "discount_minor");
        assert!(after >= before, "trước {before}, sau {after}");
    })
    .await
    .unwrap();
}

/// Rượu cùng một món thường: rượu không tính vào điều kiện, món kia đủ điều kiện thì phí giao của đơn vẫn được giảm.
#[tokio::test]
async fn phi_giao_cua_don_co_ruou() {
    TestDatabase::run(async |test| {
        let app = with_module(depended(TestApp::builder(test)));
        let store = stock_up(people(app).build().await.unwrap()).await;
        let drinks = category(&store, "Ruou").await;
        ok(&store, "boss", "PUT", &format!("/catalog/categories/{drinks}/rule-groups"), Some(json!({"groups": ["label-07"]}))).await;
        // Thử thẳng phép tính với nhãn cấm lấy từ `catalog`: bán rượu cần giấy tờ mà test không dựng.
        let service = service(&store);
        let line = |variant: &str, product: &str, amount: i64| crate::offers::Line { variant_id: uuid(variant), product_id: uuid(product), quantity: 1, amount, before: None, everyone: None, from_price_list: false, tax_category: None };
        let make = async |sku: &str, more: Value| {
            let mut body = json!({"kind": "physical", "translations": [{"locale": "vi", "name": sku}], "variants": [{"sku": sku, "price": {"amount_minor": 100_000}}]});
            merge(&mut body, more);
            let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
            (id(&made), id(&made["variants"][0]))
        };
        let (wine, wine_v) = make("VANG", json!({"category_ids": [drinks]})).await;
        let (cup, cup_v) = make("COC", json!({})).await;
        store.runs(json!({"title": "Miễn phí giao từ 500.000", "min_amount_minor": 50_000, "benefit": {"kind": "shipping_percent", "percent": "100"}})).await;
        let of = async |lines: Vec<crate::offers::Line>| {
            let ready = service.ready(&store.default_tenant(), root(&store).as_uuid(), autoxide_kernel::currency::Currency::VND, Default::default(), &lines, &[], None).await.unwrap();
            let steps = crate::engine::shipping(&ready.basket, &ready.rules, &[], 30_000).unwrap();
            steps[0].result.as_ref().map(|cut| cut.amount).map_err(|reason| reason.as_str())
        };
        let alone = of(vec![line(&wine_v, &wine, 5_000_000)]).await;
        let mixed = of(vec![line(&wine_v, &wine, 5_000_000), line(&cup_v, &cup, 60_000)]).await;
        assert_eq!((alone, mixed), (Err("no_goods"), Ok(30_000)));
    })
    .await
    .unwrap();
}

/// Mua 2 áo tặng 1 phụ kiện, trong giỏ còn đồng hồ cũng thuộc nhóm quà nhưng không được tặng: đồng hồ giữ nguyên giá, thuế của nó đúng, trả lại nó thì hoàn đủ tiền của nó.
#[tokio::test]
async fn tra_mon_ngoai_bo_qua() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let standard = json!({"tax_category": "vat.standard"});
        let (shirt, socks, watch) = (store.goods("AO", 100_000).await, store.goods("TAT", 50_000).await, store.goods_with("DONGHO", 1_000_000, standard).await.1);
        let only = |ids: &[&str]| -> Value { ids.iter().map(|id| json!({"kind": "variant", "id": id})).collect() };
        store.runs(json!({"title": "Mua 2 áo tặng 1 phụ kiện", "include": only(&[&shirt]), "gifts": only(&[&socks, &watch]),
            "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}})).await;
        let order = store.guest_buys(&[(&shirt, 2), (&socks, 1), (&watch, 1)], json!({})).await;
        let seen = store.seen(&order).await;
        let line = |id: &str| seen["lines"].as_array().unwrap().iter().find(|line| line["variant_id"] == json!(id)).unwrap();
        // 50.000 chia trên bộ 250.000: áo 40.000, tất 10.000.
        assert_eq!([&shirt, &socks, &watch].map(|id| minor(line(id), "total_minor")), [160_000, 40_000, 1_000_000]);
        assert_eq!(minor(line(&watch), "tax_minor"), 90_909, "10% trong 1.000.000 đã gồm thuế");
        for step in ["confirm", "ship", "deliver"] {
            store.step(&order, step).await;
        }
        let mut back = Vec::new();
        for (key, id_) in [("1", &watch), ("2", &socks)] {
            let body = json!({"order_id": id(&order), "key": key, "reason": "defective", "lines": [{"part_id": line(id_)["parts"][0]["id"], "quantity": 1}]});
            let made = id(&ok(&store, "boss", "POST", "/orders/returns", Some(body)).await);
            let got = ok(&store, "boss", "POST", &format!("/orders/returns/{made}/receive"), Some(json!({"refund_shipping": false}))).await;
            back.push(minor(&got, "total_minor"));
        }
        assert_eq!(back, [1_000_000, 40_000]);
        audit_tenant(&store.default_tenant()).await;
    })
    .await
    .unwrap();
}

/// Trong đợt khuyến mại tập trung (hạn mức 100%): xem trước, thử giỏ và đơn ra cùng một số, và khoản giảm nói bao nhiêu thì bớt đúng bấy nhiêu.
#[tokio::test]
async fn dot_tap_trung_noi_gi_giam_nay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        store.clock().set(at("2026-12-26T03:00:00Z"));
        let (a, b) = (store.goods("A", 100_000).await, store.goods("B", 80_000).await);
        for (priority, benefit) in [
            (1, json!({"kind": "buy_get", "percent": "50", "buy_quantity": 1, "get_quantity": 1})),
            (2, json!({"kind": "amount", "percent": null, "amount_minor": 130_000})),
            (3, json!({"percent": "5"})),
        ] {
            let dates = json!({"priority": priority, "benefit": benefit, "starts_at": "2026-12-26T00:00:00Z", "ends_at": "2026-12-30T00:00:00Z"});
            let made = store.drafts(dates).await;
            let uri = format!("/promotions/programs/{made}");
            ok(&store, "boss", "PUT", &format!("{uri}/legal"), Some(json!({"exemption": "concentrated_period"}))).await;
            ok(&store, "boss", "POST", &format!("{uri}/activate"), None).await;
        }
        let cart = [(a.as_str(), 1), (b.as_str(), 1)];
        // 180.000 − 40.000 − 130.000 = 10.000, rồi 5% của 10.000.
        assert_eq!(minor(&store.tries(&cart, json!({})).await, "discount_minor"), 170_500);
        let order = store.seen(&store.guest_buys(&cart, json!({})).await).await;
        let taken: Vec<i64> = order["discounts"].as_array().unwrap().iter().map(|one| minor(one, "amount_minor")).collect();
        assert_eq!((taken, minor(&order["amounts"], "discount_minor")), (vec![40_000, 130_000, 500], 170_500));
    })
    .await
    .unwrap();
}
