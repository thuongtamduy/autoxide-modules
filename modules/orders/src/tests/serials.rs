//! Đơn có hàng ghi số sê-ri: kho đòi chọn chiếc thì đơn vẫn ở nguyên chỗ cũ, chọn rồi giao tiếp được, hay huỷ được.

use super::review3::row;
use super::*;

/// Bấm giao khi chưa chọn chiếc: kho từ chối. Khách huỷ thì phải huỷ được.
#[tokio::test]
async fn giao_hut_vi_so_se_ri_roi_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let phone = store.goods("MAY", 108_000, 1).await;
        let body = json!({"warehouse_id": store.house, "variant_id": phone, "serials": ["S1"]});
        ok(&store, "boss", "POST", "/inventory/serials", Some(body)).await;
        let (order, _) = store.guest_buys(&[(&phone, 1)], json!({})).await;
        store.step(&order, "confirm").await;
        let ship = format!("/orders/{}/ship", id(&order));
        refused(
            &store,
            "boss",
            "POST",
            &ship,
            Some(json!({})),
            (409, "inventory.serials_required"),
        )
        .await;
        // Không đợi lượt đối soát: đơn trở lại chỗ sửa và huỷ được, hàng vẫn giữ cho đơn.
        assert_eq!(row(&store, &order).await.stock, "to_keep");
        pass(&store, Duration::from_hours(24)).await;
        assert_eq!(row(&store, &order).await.stock, "held");
        let cancel = format!("/orders/{}/cancel", id(&order));
        let why = json!({"reason": "buyer_asked"});
        let (status, answer) = call(&store, "boss", "POST", &cancel, Some(why)).await;
        assert!(status.is_success(), "đơn chưa giao mà không huỷ được: {answer}");
    })
    .await
    .unwrap();
}

/// Lô đã giữ hết hạn, lô thay thế ghi đủ số sê-ri: chọn chiếc của lô mới rồi thì giao được.
#[tokio::test]
async fn lo_het_han_thi_chon_chiec_lo_khac() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let body = json!({"kind": "physical", "tax_category": "vat.standard_reducible",
            "translations": [{"locale": "vi", "name": "Sữa", "unit": "hộp"}],
            "variants": [{"sku": "SUA", "price": {"amount_minor": 108_000}, "track_lots": true, "track_expiry": true}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        ok(&store, "boss", "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
        let milk = id(&made["variants"][0]);
        for (lot, day, code) in [("A", "2026-12-25", "A1"), ("B", "2099-01-01", "B1")] {
            let body = json!({"warehouse_id": store.house, "kind": "receipt", "reason": "purchase", "lines": [
                {"variant_id": milk, "quantity": 1, "lot": {"code": lot, "expires_on": day}, "serials": [code]}]});
            ok(&store, "boss", "POST", "/inventory/movements", Some(body)).await;
        }
        let (order, _) = store.guest_buys(&[(&milk, 1)], json!({})).await;
        store.step(&order, "confirm").await;
        pass(&store, Duration::from_hours(24 * 7)).await;
        let ship = format!("/orders/{}/ship", id(&order));
        refused(&store, "boss", "POST", &ship, Some(json!({})), (409, "inventory.serials_required")).await;
        let now = row(&store, &order).await;
        let key = format!("{}:{}", now.id, now.hold_attempt);
        let inventory = store.api::<dyn Inventory>().unwrap();
        let hold = inventory.find_hold(&store.default_tenant(), HoldKey::new("orders", &key)).await.unwrap().unwrap();
        let uri = format!("/inventory/holds/{}/serials", hold.id);
        let picked = |code: &str| {
            let lines = json!([{"variant_id": milk, "serials": [code]}]);
            Some(json!({"warehouse_id": store.house, "lines": lines}))
        };
        refused(&store, "boss", "PUT", &uri, picked("A1"), (409, "inventory.serial_in_other_lot")).await;
        ok(&store, "boss", "PUT", &uri, picked("B1")).await;
        ok(&store, "boss", "POST", &ship, Some(json!({}))).await;
        assert_eq!(row(&store, &order).await.stock, "committed");
    })
    .await
    .unwrap();
}

async fn hold_of(store: &Store, order: &Value) -> Uuid {
    let now = row(store, order).await;
    let key = format!("{}:{}", now.id, now.hold_attempt);
    let inventory = store.api::<dyn Inventory>().unwrap();
    inventory
        .find_hold(&store.default_tenant(), HoldKey::new("orders", &key))
        .await
        .unwrap()
        .unwrap()
        .id
}

async fn milk_of(store: &Store) -> String {
    let body = json!({"kind": "physical", "tax_category": "vat.standard_reducible",
        "translations": [{"locale": "vi", "name": "Sữa", "unit": "hộp"}],
        "variants": [{"sku": "SUA", "price": {"amount_minor": 108_000}, "track_lots": true, "track_expiry": true}]});
    let made = ok(store, "boss", "POST", "/catalog/products", Some(body)).await;
    ok(store, "boss", "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
    id(&made["variants"][0])
}

async fn comes(store: &Store, milk: &str, lot: &str, day: &str, codes: &[&str]) {
    let body = json!({"warehouse_id": store.house, "kind": "receipt", "reason": "purchase", "lines": [
        {"variant_id": milk, "quantity": codes.len(), "lot": {"code": lot, "expires_on": day}, "serials": codes}]});
    ok(store, "boss", "POST", "/inventory/movements", Some(body)).await;
}

/// Hai đơn giữ A1, A2; A2 vỡ; đơn 1 đã chọn A1 và chờ giao. Đơn 2 lấy B1 đang nằm trong kho.
#[tokio::test]
async fn hai_don_mot_chiec_con_lai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let milk = milk_of(&store).await;
        comes(&store, &milk, "A", "2098-01-01", &["A1", "A2"]).await;
        comes(&store, &milk, "B", "2099-01-01", &["B1", "B2"]).await;
        let (one, _) = store.guest_buys(&[(&milk, 1)], json!({})).await;
        let (two, _) = store.guest_buys(&[(&milk, 1)], json!({})).await;
        store.step(&one, "confirm").await;
        store.step(&two, "confirm").await;
        let out = json!({"warehouse_id": store.house, "kind": "issue", "reason": "damage", "lines": [
            {"variant_id": milk, "quantity": 1, "lot": {"code": "A"}, "serials": ["A2"]}]});
        ok(&store, "boss", "POST", "/inventory/movements", Some(out)).await;
        let picked = |code: &str| Some(json!({"warehouse_id": store.house, "lines": [{"variant_id": milk, "serials": [code]}]}));
        let uri = |hold: Uuid| format!("/inventory/holds/{hold}/serials");
        ok(&store, "boss", "PUT", &uri(hold_of(&store, &one).await), picked("A1")).await;
        let (status, chosen) = call(&store, "boss", "PUT", &uri(hold_of(&store, &two).await), picked("B1")).await;
        let (shipped, answer) = call(&store, "boss", "POST", &format!("/orders/{}/ship", id(&two)), Some(json!({}))).await;
        assert!(status.is_success() && shipped.is_success(), "chọn B1: {chosen}\ngiao: {answer}");
    })
    .await
    .unwrap();
}

/// Bấm giao, chọn chiếc, huỷ, giao cùng lúc nhiều vòng: đơn dừng ở một chỗ có nghĩa, kho khớp với đơn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn giao_chon_huy_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let phone = store.goods("MAY", 108_000, 40).await;
        let codes: Vec<String> = (0..40).map(|n| format!("S{n}")).collect();
        let body = json!({"warehouse_id": store.house, "variant_id": phone, "serials": codes});
        ok(&store, "boss", "POST", "/inventory/serials", Some(body)).await;
        for round in 0..8 {
            let (order, _) = store.guest_buys(&[(&phone, 1)], json!({})).await;
            store.step(&order, "confirm").await;
            let own = hold_of(&store, &order).await;
            let ship = (format!("/orders/{}/ship", id(&order)), "POST", json!({}));
            let pick = (format!("/inventory/holds/{own}/serials"), "PUT",
                json!({"warehouse_id": store.house, "lines": [{"variant_id": phone, "serials": [format!("S{round}")]}]}));
            let cancel = (format!("/orders/{}/cancel", id(&order)), "POST", json!({"reason": "buyer_asked"}));
            let mut works = vec![ship.clone(), pick, ship.clone(), ship];
            if round % 2 == 0 { works.push(cancel) }
            let tasks: Vec<_> = works.into_iter().map(|(uri, method, body)| {
                let store = store.clone();
                tokio::spawn(async move { let (status, answer) = call(&store, "boss", method, &uri, Some(body)).await; (uri, status.as_u16(), answer) })
            }).collect();
            for task in tasks {
                let (uri, status, answer) = task.await.unwrap();
                assert!(status < 500, "{uri} {status} {answer}");
            }
            drain(&store).await;
            let now = row(&store, &order).await;
            if now.status != "shipped" && now.status != "cancelled" {
                // Vẫn phải giao được.
                let uri = format!("/inventory/holds/{}/serials", hold_of(&store, &order).await);
                let body = json!({"warehouse_id": store.house, "lines": [{"variant_id": phone, "serials": [format!("S{round}")]}]});
                ok(&store, "boss", "PUT", &uri, Some(body)).await;
                store.step(&order, "ship").await;
                assert_eq!(row(&store, &order).await.stock, "committed");
            }
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}
