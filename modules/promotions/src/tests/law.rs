//! Luật khuyến mại qua API: hạn mức, lời khai, thông tin phải công khai, hàng không được khuyến mại, và chế độ chỉ cảnh báo.

use super::*;

const PROGRAMS: &str = "/promotions/programs";

async fn draft(store: &Store, change: Value) -> String {
    let body = Some(json!({"program": plan(change)}));
    id(&ok(store, "boss", "POST", PROGRAMS, body).await)
}

/// (bật được không, mã các điều phải xem).
async fn check(store: &Store, id: &str) -> (bool, Vec<String>) {
    let seen = get(store, &format!("{PROGRAMS}/{id}/check")).await;
    let findings = seen["findings"].as_array().unwrap().iter();
    (seen["ready"] == true, findings.map(|one| text(&one["code"])).collect())
}

/// Bật; trả mã các điều chặn, rỗng là đã bật.
async fn activate(store: &Store, id: &str) -> Vec<String> {
    let (status, answer) =
        call(store, "boss", "POST", &format!("{PROGRAMS}/{id}/activate"), None).await;
    if status.is_success() {
        return Vec::new();
    }
    assert_eq!(
        (status.as_u16(), &answer["code"]),
        (409, &json!("promotions.not_ready")),
        "{answer}"
    );
    problems(&answer).into_iter().map(|one| one.replace("program:", "")).collect()
}

async fn declare(store: &Store, who: &str, id: &str, legal: Value) -> (StatusCode, Value) {
    call(store, who, "PUT", &format!("{PROGRAMS}/{id}/legal"), Some(legal)).await
}

/// Quá 50% thì không bật được, trừ khi khai đúng trường hợp luật cho; câu trả lời nêu điều luật bằng hai thứ tiếng.
#[tokio::test]
async fn han_muc_nam_muoi_phan_tram() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let half = draft(&store, json!({"benefit": {"percent": "50"}})).await;
        assert_eq!(activate(&store, &half).await, Vec::<String>::new());
        let above = draft(&store, json!({"benefit": {"percent": "50.01"}})).await;
        assert_eq!(activate(&store, &above).await, ["above_legal_limit"]);
        let seen = get(&store, &format!("{PROGRAMS}/{above}/check")).await;
        let basis = &seen["findings"][0]["basis"];
        assert_eq!((&basis["document"], &basis["article"]), (&json!("Thông tư 39/2025/TT-BCT"), &json!("Điều 4 khoản 1")));
        assert!(text(&basis["text_vi"]).contains("50%") && text(&basis["url"]).starts_with("https://"));
        assert_eq!((seen["law_reviewed_on"].as_str(), seen["exemptions"].as_array().unwrap().len()), (Some("2026-12-26"), 6));
        // Khai là khuyến mại tập trung, mà ngày chạy không nằm trong đợt nào: vẫn không được.
        declare(&store, "boss", &above, json!({"exemption": "concentrated_period"})).await;
        assert_eq!(activate(&store, &above).await, ["above_legal_limit"]);
        // Chương trình có quyết định của cơ quan nhà nước: phải ghi số quyết định.
        declare(&store, "boss", &above, json!({"exemption": "official_program"})).await;
        assert_eq!(activate(&store, &above).await, ["exemption_without_reference"]);
        let (status, seen) = declare(&store, "boss", &above, json!({"exemption": "official_program", "exemption_reference": "QĐ 01/QĐ-VIDU"})).await;
        assert_eq!((status.as_u16(), &seen["data"]["legal"]["exemption"]), (200, &json!("official_program")));
        assert_eq!(activate(&store, &above).await, Vec::<String>::new());
        // Mua 1 tặng 1 là quà 100% giá hàng mua; mua 2 tặng 1 vừa đúng 50%.
        let gift = |buy: i64| json!({"benefit": {"kind": "buy_get", "percent": null, "buy_quantity": buy, "get_quantity": 1}});
        assert_eq!(activate(&store, &draft(&store, gift(1)).await).await, ["above_legal_limit"]);
        assert_eq!(activate(&store, &draft(&store, gift(2)).await).await, Vec::<String>::new());
        let tiers = json!({"benefit": {"kind": "tiers", "percent": null, "tiers": [{"from_quantity": 2, "percent": "10"}, {"from_quantity": 9, "percent": "60"}]}});
        assert_eq!(activate(&store, &draft(&store, tiers).await).await, ["above_legal_limit"]);
        // Thực phẩm tươi sống: không có hạn mức giảm giá.
        let fresh = draft(&store, json!({"benefit": {"percent": "80"}})).await;
        declare(&store, "boss", &fresh, json!({"exemption": "fresh_food"})).await;
        assert_eq!(activate(&store, &fresh).await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Trong đợt khuyến mại tập trung: chỉ khi MỌI ngày chạy nằm trong đợt.
#[tokio::test]
async fn dot_khuyen_mai_tap_trung() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let tet = async |from: &str, to: &str| {
            let made = draft(
                &store,
                json!({"benefit": {"percent": "70"}, "starts_at": from, "ends_at": to}),
            )
            .await;
            declare(&store, "boss", &made, json!({"exemption": "concentrated_period"})).await;
            activate(&store, &made).await
        };
        // 0 giờ 07/01 tới 0 giờ 06/02/2027, giờ Việt Nam: trọn 30 ngày trước Tết.
        assert_eq!(tet("2027-01-06T17:00:00Z", "2027-02-05T17:00:00Z").await, Vec::<String>::new());
        assert_eq!(
            tet("2027-01-06T17:00:00Z", "2027-02-05T17:00:01Z").await,
            ["above_legal_limit"]
        );
        assert_eq!(
            tet("2027-01-06T16:59:59Z", "2027-01-20T17:00:00Z").await,
            ["above_legal_limit"]
        );
    })
    .await
    .unwrap();
}

/// Bật được không có nghĩa là mọi món được giảm tới đó: trần giữ lại trên giá thật của từng dòng, tính cả đợt giảm giá đang có.
#[tokio::test]
async fn tran_tren_tung_dong_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 200_000).await;
        // Bớt 150.000 mỗi món: bật được vì tuỳ giá hàng, nhưng món 200.000 chỉ được bớt 100.000.
        store.runs(json!({"title": "Bớt 150.000", "benefit": {"kind": "amount_each", "percent": null, "amount_minor": 150_000}})).await;
        let trial = store.tries(&[(&pan, 1)], json!({})).await;
        let step = &trial["steps"][0];
        assert_eq!((minor(step, "amount_minor"), &step["lowered_by"]), (100_000, &json!(["legal_cap"])));
        assert!(text(&step["explanation"]).contains("tới hạn mức khuyến mại theo luật"));
        // `catalog` đang giảm từ 200.000 còn 120.000: chỉ còn 20.000.
        store.clock().advance(Duration::from_mins(5));
        let sale = json!({"org_id": root(&store).as_uuid(), "ends_at": "2026-08-25T00:00:00Z", "items": [{"variant_id": pan, "amount_minor": 120_000}]});
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(sale)).await;
        store.clock().advance(Duration::from_mins(5));
        drain(&store).await;
        let trial = store.tries(&[(&pan, 2)], json!({})).await;
        let line = &trial["lines"][0];
        assert_eq!((minor(line, "normal_minor"), minor(line, "discount_minor"), minor(line, "total_minor")), (400_000, 40_000, 200_000));
    })
    .await
    .unwrap();
}

/// Miễn phí giao là dịch vụ tặng kèm: không quá 50% giá hàng.
#[tokio::test]
async fn phi_giao_khong_qua_nua_gia_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let cup = store.goods("COC", 40_000).await;
        store.runs(json!({"title": "Miễn phí giao", "benefit": {"kind": "shipping_percent", "percent": "100"}})).await;
        let cart = store.guest_cart(&[(&cup, 1)]).await;
        let quote = store.quote("", Some(&cart), json!({})).await;
        assert_eq!((minor(&quote, "shipping_minor"), minor(&quote, "total_minor")), (10_000, 50_000));
    })
    .await
    .unwrap();
}

/// Chưa khai tên, địa chỉ, số điện thoại, địa bàn thì chưa bật được: luật buộc công khai chúng.
#[tokio::test]
async fn phai_khai_thuong_nhan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let root = root(&store).as_uuid();
        settle_in(&store, root, json!({"seller_phone": null})).await;
        let made = draft(&store, json!({"max_uses": 5, "trigger": "code"})).await;
        assert_eq!(check(&store, &made).await, (false, ["seller_missing", "no_codes", "limit_not_announced"].map(str::to_owned).to_vec()));
        assert_eq!(activate(&store, &made).await, ["seller_missing"]);
        settle_in(&store, root, json!({})).await;
        assert!(check(&store, &made).await.0);
        ok(&store, "boss", "POST", "/promotions/codes", Some(json!({"program_id": made, "code": "ABC", "terms": {}}))).await;
        ok(&store, "boss", "PUT", &format!("{PROGRAMS}/{made}"), Some(json!({"program": plan(json!({"max_uses": 5, "trigger": "code", "terms": "Năm đơn đầu tiên."}))}))).await;
        assert_eq!(check(&store, &made).await, (true, vec![]));
    })
    .await
    .unwrap();
}

/// Lời khai với pháp luật: chỉ một người đang đăng nhập; sửa nội dung thì thông báo cũ không còn giá trị; ngày thông báo không ở tương lai.
#[tokio::test]
async fn loi_khai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let made = draft(&store, json!({})).await;
        let told = json!({"notified_on": "2026-08-19", "notice_reference": "TB-01"});
        let (_, seen) = declare(&store, "boss", &made, told.clone()).await;
        assert_eq!(seen["data"]["legal"], json!({"exemption": "none", "exemption_reference": null, "notified_on": "2026-08-19", "notice_reference": "TB-01", "cost_compared": false}));
        let (status, wrong) = declare(&store, "boss", &made, json!({"exemption": "x", "notified_on": "2026-08-21"})).await;
        assert_eq!((status.as_u16(), problems(&wrong)), (422, vec!["exemption:choice".to_owned(), "notified_on:future".to_owned()]));
        let client = store.mcp("boss").await.unwrap();
        let args = json!({"id": made, "version": "*", "legal": told});
        let answer = client.call_tool(autoxide_testkit::tool("promotions.declare_program_legal", args)).await.unwrap();
        assert_eq!(answer.is_error, Some(true));
        assert!(format!("{answer:?}").contains("promotions.person_required"), "{answer:?}");
        client.cancel().await.unwrap();
        let body = Some(json!({"program": plan(json!({"benefit": {"percent": "20"}}))}));
        let changed = ok(&store, "boss", "PUT", &format!("{PROGRAMS}/{made}"), body).await;
        assert_eq!(changed["legal"]["notified_on"], json!(null));
        ok(&store, "boss", "POST", &format!("{PROGRAMS}/{made}/activate"), None).await;
        let (status, answer) = declare(&store, "boss", &made, json!({})).await;
        assert_eq!((status.as_u16(), &answer["code"]), (409, &json!("promotions.program_running")));
    })
    .await
    .unwrap();
}

/// Rượu, thuốc lá, thuốc, sữa thay thế sữa mẹ (theo nhóm luật của `catalog`): nêu đích danh thì không bật được; nằm trong danh mục thì tự bị bỏ qua.
#[tokio::test]
async fn hang_khong_duoc_khuyen_mai() {
    TestDatabase::run(async |test| {
        let app = with_module(depended(TestApp::builder(test)));
        let store = stock_up(people(app).build().await.unwrap()).await;
        let category = json!({"translations": [{"locale": "vi", "name": "Đồ uống có cồn"}]});
        let category = id(&ok(&store, "boss", "POST", "/catalog/categories", Some(category)).await);
        let groups = json!({"groups": ["label-07"]});
        ok(&store, "boss", "PUT", &format!("/catalog/categories/{category}/rule-groups"), Some(groups)).await;
        let make = async |sku: &str, more: Value| {
            let mut body = json!({"kind": "physical", "translations": [{"locale": "vi", "name": sku}], "variants": [{"sku": sku, "price": {"amount_minor": 100_000}}]});
            merge(&mut body, more);
            let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
            (id(&made), id(&made["variants"][0]))
        };
        let (wine, bottle) = make("VANG", json!({"category_ids": [category]})).await;
        let (_, pan) = make("CHAO", json!({})).await;
        let service = service(&store);
        let day = crate::service::day_of(Timestamp::now());
        let ids = [uuid(&bottle), uuid(&pan)];
        let banned = service.not_promotable(&store.default_tenant(), ids, &[], day).await.unwrap();
        assert_eq!(banned.into_iter().collect::<Vec<_>>(), [uuid(&bottle)]);
        for (kind, target) in [("product", &wine), ("variant", &bottle)] {
            let body = json!({"program": plan(json!({"include": [{"kind": kind, "id": target}]}))});
            let answer = refused(&store, "boss", "POST", PROGRAMS, Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), ["include.0.id:goods_not_promotable"], "{kind}");
        }
        // Soạn khi danh mục chưa được xếp nhóm, xếp rồi mới bật: vẫn bị chặn.
        ok(&store, "boss", "PUT", &format!("/catalog/categories/{category}/rule-groups"), Some(json!({"groups": []}))).await;
        let named = draft(&store, json!({"include": [{"kind": "product", "id": wine}]})).await;
        let groups = json!({"groups": ["label-07"]});
        ok(&store, "boss", "PUT", &format!("/catalog/categories/{category}/rule-groups"), Some(groups)).await;
        assert_eq!(activate(&store, &named).await, ["goods_not_promotable"]);
        // Loại nó ra, hay chỉ nhắm cả danh mục, thì bật được.
        let without = draft(&store, json!({"include": [{"kind": "category", "id": category}], "exclude": [{"kind": "product", "id": wine}]})).await;
        assert_eq!(activate(&store, &without).await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Chế độ cảnh báo, và máy chủ không bán ở Việt Nam.
#[tokio::test]
async fn cau_hinh_may_chu() {
    TestDatabase::run(async |test| {
        let with = async |name: &'static str, value: &'static str| {
            stock_up(people(builder(test).setting(name, value)).build().await.unwrap()).await
        };
        let store = with("APP_PROMOTIONS_LIMIT_MODE", "warn").await;
        let pan = store.goods("CHAO", 100_000).await;
        let deep = json!({"benefit": {"percent": "70"}});
        let made = draft(&store, deep.clone()).await;
        assert_eq!(check(&store, &made).await, (true, vec!["above_legal_limit".to_owned()]));
        assert_eq!(activate(&store, &made).await, Vec::<String>::new());
        let step = &store.tries(&[(&pan, 1)], json!({})).await["steps"][0];
        assert_eq!(
            (minor(step, "amount_minor"), minor(step, "above_legal_limit_minor")),
            (70_000, 20_000)
        );
    })
    .await
    .unwrap();
    TestDatabase::run(async |test| {
        let app =
            people(builder(test).setting("APP_PROMOTIONS_LAW_PACK", "none")).build().await.unwrap();
        let store = stock_up(app).await;
        settle_in(&store, root(&store).as_uuid(), json!({"seller_name": null})).await;
        let made = draft(&store, json!({"benefit": {"percent": "90"}})).await;
        assert_eq!(check(&store, &made).await, (true, vec![]));
        assert_eq!(activate(&store, &made).await, Vec::<String>::new());
    })
    .await
    .unwrap();
}
