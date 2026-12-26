//! Website: chương trình công khai với đủ thông tin luật buộc nêu, và giá sau khuyến mại đúng như khi mua một món.

use super::*;

const PUBLIC: &str = "/promotions/public";

async fn listed(store: &Store, query: &str) -> Vec<Value> {
    let page = call(store, "", "GET", &format!("{PUBLIC}/programs{query}"), None).await.1;
    page["data"].as_array().unwrap_or_else(|| panic!("{page}")).clone()
}

#[tokio::test]
async fn chuong_trinh_cong_khai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let terms = json!({"name": "TENNOIBO", "listed": true, "terms": "Áp dụng tại mọi cửa hàng.", "max_uses": 2, "budget_minor": 1_000_000});
        let (shown, _) = store.runs_with_code("CHUNG", terms, json!({})).await;
        // Mã riêng, mã sinh hàng loạt, mã đã tắt của chính chương trình đó không bao giờ hiện.
        let add = async |code: &str, terms: Value| {
            let body = json!({"program_id": shown, "code": code, "terms": terms});
            ok(&store, "boss", "POST", "/promotions/codes", Some(body)).await
        };
        add("MOTLAN", json!({"max_uses": 1})).await;
        add("DATAT", json!({"active": false})).await;
        add("HETHAN", json!({"expires_at": "2026-08-20T00:00:00Z"})).await;
        ok(&store, "boss", "POST", "/promotions/code-batches", Some(json!({"program_id": shown, "key": "k", "quantity": 5, "max_uses": 9}))).await;
        drain(&store).await;
        store.runs(json!({"title": "CHUATOI", "listed": true, "starts_at": "2026-08-25T00:00:00Z"})).await;
        let hidden = store.runs(json!({"title": "KHONGHIEN"})).await;
        let all = listed(&store, "").await;
        assert_eq!(all.len(), 1, "{all:?}");
        let one = &all[0];
        assert_eq!((&one["codes"], &one["max_uses"], &one["uses_left"]), (&json!(["CHUNG"]), &json!(2), &json!(2)));
        assert_eq!(one["seller"], json!({"name": "Cửa hàng Ví Dụ", "address": "1 Đường Ví Dụ", "phone": "+842800000000", "area": "Toàn quốc"}));
        for part in ["TENNOIBO", "budget", "used_minor", "group_ids"] {
            assert!(!one.to_string().contains(part), "{one}");
        }
        store.guest_buys(&[(&pan, 1)], typed(&["CHUNG"])).await;
        let uri = format!("{PUBLIC}/programs/{shown}");
        assert_eq!(ok(&store, "", "GET", &uri, None).await["uses_left"], json!(1));
        let gone = (404, "promotions.program_not_found");
        refused(&store, "", "GET", &format!("{PUBLIC}/programs/{hidden}"), None, gone).await;
        refused(&store, "", "GET", &format!("{PUBLIC}/programs?site=khong-co"), None, (404, "promotions.site_not_found")).await;
        // Tắt cho nơi bán này, hay dừng: hết hiện.
        let off = json!({"enabled": false, "reason": "other"});
        ok(&store, "boss", "PUT", &format!("/promotions/units/{}/programs/{shown}", root(&store).as_uuid()), Some(off)).await;
        assert_eq!(listed(&store, "").await.len(), 0);
        refused(&store, "", "GET", &uri, None, gone).await;
    })
    .await
    .unwrap();
}

/// Giá ở website bằng đúng giá khi mua một món trong giỏ, và chỉ gồm khuyến mại ai cũng được.
#[tokio::test]
async fn gia_sau_khuyen_mai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (pan, cup) = (store.goods("CHAO", 100_000).await, store.goods("COC", 50_000).await);
        let prices = async || {
            let uri = format!("{PUBLIC}/prices?variant_ids={pan},{cup},{}", Uuid::from_u128(9));
            let all = ok(&store, "", "GET", &uri, None).await;
            let row = |id: &str| all.as_array().unwrap().iter().find(|one| one["variant_id"] == id).unwrap().clone();
            assert_eq!(all.as_array().unwrap().len(), 2, "món không có thì vắng mặt: {all}");
            (row(&pan), row(&cup))
        };
        let (plain, _) = prices().await;
        assert_eq!((minor(&plain, "price_minor"), &plain["program_ids"], &plain["until"]), (100_000, &json!([]), &json!(null)));
        let ten = store.runs(json!({"ends_at": "2026-08-22T00:00:00Z"})).await;
        store.runs(json!({"title": "Từ 60.000", "min_amount_minor": 60_000, "benefit": {"kind": "amount", "percent": null, "amount_minor": 5_000}})).await;
        // Không vào giá: cần mã, cần đăng nhập, cần nhiều món, hay của phí giao.
        store.runs_with_code("CANMA", json!({}), json!({})).await;
        store.runs(json!({"title": "Đơn đầu", "first_order": true})).await;
        store.runs(json!({"title": "Mua 2 tặng 1", "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}})).await;
        store.runs(json!({"title": "Phí giao", "benefit": {"kind": "shipping_percent", "percent": "100"}})).await;
        let (big, small) = prices().await;
        assert_eq!((minor(&big, "amount_minor"), minor(&big, "price_minor")), (100_000, 85_000));
        assert_eq!((minor(&small, "price_minor"), &small["program_ids"]), (45_000, &json!([ten])));
        assert_eq!(big["until"], "2026-08-22T00:00:00Z");
        for (variant, shown) in [(&pan, &big), (&cup, &small)] {
            let cart = store.guest_cart(&[(variant, 1)]).await;
            let quote = store.quote("", Some(&cart), json!({"shipping_method": store.pickup})).await;
            assert_eq!(quote["total_minor"], shown["price_minor"]);
        }
        for wrong in ["", "x", &vec![Uuid::nil().to_string(); 1].join(",").replace('0', "g")] {
            let uri = format!("{PUBLIC}/prices?variant_ids={wrong}");
            refused(&store, "", "GET", &uri, None, (422, "validation_failed")).await;
        }
    })
    .await
    .unwrap();
}

/// Website của một nút: chương trình của nút đó và các nút trên; hàng của nhánh khác thì không có giá.
#[tokio::test]
async fn website_cua_mot_nut() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("boss", BOSS, &everything()).build().await.unwrap();
        app.clock().set(at(OPENING));
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        for org in [tree.root, tree.a, tree.b] {
            settle_in(&app, org.as_uuid(), json!({"seller_name": format!("Nơi bán {}", org.as_uuid())})).await;
        }
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid()}});
        ok(&app, "boss", "PUT", "/kernel/settings/content.sites", Some(json!({"value": sites.to_string()}))).await;
        let (_, only_a) = goods_at(&app, "CUAA", 100_000, Some(tree.a), json!({"kind": "service"})).await;
        let whole = runs_at(&app, tree.root.as_uuid(), json!({"listed": true, "title": "Cả khách"})).await;
        let local = runs_at(&app, tree.a.as_uuid(), json!({"listed": true, "title": "Riêng A", "benefit": {"kind": "amount", "percent": null, "amount_minor": 1_000}})).await;
        let shown = async |site: &str| -> Vec<String> {
            let page = call(&app, "", "GET", &format!("{PUBLIC}/programs?order=asc{site}"), None).await.1;
            page["data"].as_array().unwrap().iter().map(id).collect()
        };
        assert_eq!(shown("").await, std::slice::from_ref(&whole));
        assert_eq!(shown("&site=a").await, [whole.clone(), local.clone()]);
        assert_eq!(shown("&site=b").await, [whole]);
        let seller = ok(&app, "", "GET", &format!("{PUBLIC}/programs/{local}?site=a"), None).await["seller"]["name"].clone();
        assert_eq!(seller, json!(format!("Nơi bán {}", tree.a.as_uuid())));
        let price = async |site: &str| ok(&app, "", "GET", &format!("{PUBLIC}/prices?variant_ids={only_a}{site}"), None).await;
        assert_eq!(minor(&price("&site=a").await[0], "price_minor"), 89_000);
        assert_eq!(price("&site=b").await, json!([]));
        // Website của cả khách bán theo giá, và khuyến mại, của nút gốc.
        assert_eq!(minor(&price("").await[0], "price_minor"), 90_000);
    })
    .await
    .unwrap();
}
