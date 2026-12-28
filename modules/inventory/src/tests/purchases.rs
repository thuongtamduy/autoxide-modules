//! Nhà cung cấp và đơn mua: về nhiều lần, về thừa, ngoại tệ, chi phí chia theo giá trị, sửa giữa chừng, đóng, trễ hẹn, gọi lại, quyền theo nút.

use autoxide_kernel::access::Scope;
use autoxide_kernel::time::Timestamp;
use autoxide_notifications::api::Notifier;
use autoxide_notifications::api::testing::FakeNotifier;

use super::daily::new_day;
use super::*;

async fn supplier(app: &TestApp, code: &str) -> String {
    let body =
        json!({"code": code, "name": format!("Công ty {code}"), "org_id": root(app).as_uuid()});
    id(&ok(app, "ada", "POST", "/suppliers", Some(body)).await)
}

/// Nhận hàng của đơn ở đúng phiên bản vừa đọc.
async fn arrive(app: &TestApp, order: &str, body: Value) -> (u16, Value) {
    let seen = ok(app, "ada", "GET", &format!("/purchases/{order}"), None).await;
    let uri = format!("/inventory/purchases/{order}/receive");
    let version = seen["version"].as_str().unwrap();
    let (status, answer) = call(app, "ada", "POST", &uri, version, Some(body)).await;
    (status.as_u16(), answer)
}

fn line_of(order: &Value, variant: &str) -> String {
    let lines = order["lines"].as_array().unwrap().iter();
    id(lines.clone().find(|line| line["variant_id"] == variant).unwrap())
}

#[tokio::test]
async fn ve_nhieu_lan_chia_chi_phi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        let from = supplier(&app, "ncc-1").await;
        let order = json!({
            "warehouse_id": house, "supplier_id": from, "reference": "PO-1", "expected_on": "2099-01-01",
            "lines": [
                {"variant_id": pan, "quantity": 10, "unit_cost_minor": 3_000},
                {"variant_id": lid, "quantity": 7, "unit_cost_minor": 1_000},
            ],
        });
        let order = ok(&app, "ada", "POST", "/purchases", Some(order)).await;
        assert_eq!((&order["status"], &order["supplier"]["code"], &order["currency"]), (&json!("open"), &json!("NCC-1"), &json!("VND")));
        let own = id(&order);
        let (pans, lids) = (line_of(&order, &pan), line_of(&order, &lid));
        post(&app, receipt(&house, &pan, 1)).await;
        assert_eq!(stock(&app, &house, &pan).await["ordered"], 10);

        // Chuyến 1: 4 chảo (12.000) và 7 vung giá thật 7.000; cước 1.000 chia theo giá trị: 12.000 / 19.000 và 7.000 / 19.000.
        let body = json!({"reference": "HD-1", "extra_cost_minor": 1_000, "lines": [
            {"line_id": pans, "quantity": 4}, {"line_id": lids, "quantity": 7, "total_cost_minor": 7_000},
        ]});
        let (status, answer) = arrive(&app, &own, body).await;
        assert_eq!((status, &answer["data"]["status"]), (200, &json!("open")), "{answer}");
        // 631,57… và 368,42…: cộng lại đúng 1.000.
        let rows = listed(&app, "ada", &format!("/stock?warehouse_id={house}")).await;
        let cost = |variant: &str| rows.iter().find(|row| row["variant_id"] == variant).unwrap()["cost"]["amount_minor"].clone();
        assert_eq!((cost(&pan), cost(&lid)), (json!(12_632), json!(7_368)));
        assert_eq!(stock(&app, &house, &pan).await["ordered"], 6);
        let posted = listed(&app, "ada", "/ledger?reference=HD-1").await;
        assert_eq!(posted.len(), 2);

        // Về thừa: phải nói rõ là nhận.
        let more = |accept: bool| json!({"accept_more": accept, "lines": [{"line_id": pans, "quantity": 7}]});
        let (status, answer) = arrive(&app, &own, more(false)).await;
        assert_eq!((status, &answer["code"]), (409, &json!("inventory.over_delivered")));
        assert_eq!(numbers(&app, &house, &pan).await.0, 5);
        let (status, answer) = arrive(&app, &own, more(true)).await;
        assert_eq!((status, &answer["data"]["status"]), (200, &json!("received")), "{answer}");
        assert_eq!(numbers(&app, &house, &pan).await.0, 12);
        assert_eq!(stock(&app, &house, &pan).await["ordered"], 0);
        let (status, answer) = arrive(&app, &own, more(true)).await;
        assert_eq!((status, &answer["code"]), (409, &json!("inventory.purchase_closed")));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Cùng một chuyến gửi hai lần thì vào kho một lần: phiên bản cũ bị từ chối, `*` không được nhận.
#[tokio::test]
async fn goi_lai_khong_nhap_hai_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        let body = json!({"warehouse_id": house, "key": "web-1", "lines": [{"variant_id": pan, "quantity": 9}]});
        let order = ok(&app, "ada", "POST", "/purchases", Some(body.clone())).await;
        let again = ok(&app, "ada", "POST", "/purchases", Some(body.clone())).await;
        assert_eq!(id(&order), id(&again));
        let mut other = body;
        other["lines"][0]["quantity"] = json!(8);
        refused(&app, "ada", "POST", "/purchases", Some(other), (409, "inventory.key_reused")).await;
        assert_eq!(listed(&app, "ada", "/purchases").await.len(), 1);

        let uri = format!("/inventory/purchases/{}/receive", id(&order));
        let come = json!({"lines": [{"line_id": line_of(&order, &pan), "quantity": 2}]});
        let version = order["version"].as_str().unwrap();
        for expected in [200, 412] {
            let (status, answer) = call(&app, "ada", "POST", &uri, version, Some(come.clone())).await;
            assert_eq!(status.as_u16(), expected, "{answer}");
        }
        let (status, answer) = call(&app, "ada", "POST", &uri, "*", Some(come)).await;
        assert_eq!((status.as_u16(), problems(&answer)), (422, vec!["version:exact".to_owned()]));
        assert_eq!(numbers(&app, &house, &pan).await.0, 2);
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ngoai_te() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        // 10,50 USD một cái.
        let body = json!({"warehouse_id": house, "currency": "USD", "lines": [{"variant_id": pan, "quantity": 5, "unit_cost_minor": 1_050}]});
        let order = ok(&app, "ada", "POST", "/purchases", Some(body)).await;
        let own = id(&order);
        let line = line_of(&order, &pan);
        let come = |rate: Value| json!({"exchange_rate": rate, "lines": [{"line_id": line, "quantity": 3}]});
        for (rate, problem) in [
            (Value::Null, "exchange_rate:required"),
            (json!("0"), "exchange_rate:range"),
            (json!("26.000,5"), "exchange_rate:invalid"),
            (json!("1/3"), "exchange_rate:invalid"),
            (json!("-2"), "exchange_rate:invalid"),
        ] {
            let (status, answer) = arrive(&app, &own, come(rate)).await;
            assert_eq!((status, problems(&answer)), (422, vec![problem.to_owned()]));
        }
        // 31,50 USD × 25.000,5 = 787.515,75 đồng.
        let (status, answer) = arrive(&app, &own, come(json!("25000.5"))).await;
        assert_eq!(status, 200, "{answer}");
        let row = stock(&app, &house, &pan).await;
        assert_eq!(row["cost"], json!({"goods": 3, "amount_minor": 787_516, "currency": "VND"}));
        // Không giá thì không cần tỷ giá, và không chia được cước.
        let mut free = json!({"warehouse_id": house, "lines": [{"variant_id": pan, "quantity": 1}]});
        let order = ok(&app, "ada", "POST", "/purchases", Some(free.take())).await;
        let line = line_of(&order, &pan);
        for (more, problem) in [
            (json!({"extra_cost_minor": 5}), "extra_cost_minor:needs_costs"),
            (json!({"exchange_rate": "2"}), "exchange_rate:not_allowed"),
        ] {
            let mut body = json!({"lines": [{"line_id": line, "quantity": 1}]});
            for (name, value) in more.as_object().unwrap() {
                body[name] = value.clone();
            }
            let (status, answer) = arrive(&app, &id(&order), body).await;
            assert_eq!((status, problems(&answer)), (422, vec![problem.to_owned()]));
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sua_va_dong_giua_chung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        let lines = |pans: i64, lids: i64| {
            let all = [(&pan, pans), (&lid, lids)].into_iter().filter(|(_, n)| *n > 0);
            all.map(|(variant, n)| json!({"variant_id": variant, "quantity": n}))
                .collect::<Vec<_>>()
        };
        let body = json!({"warehouse_id": house, "lines": lines(5, 5)});
        let order = ok(&app, "ada", "POST", "/purchases", Some(body)).await;
        let own = format!("/purchases/{}", id(&order));
        let come = json!({"lines": [{"line_id": line_of(&order, &pan), "quantity": 3}]});
        assert_eq!(arrive(&app, &id(&order), come).await.0, 200);
        for (body, code) in [
            (json!({"lines": lines(2, 5)}), "inventory.purchase_line_received"),
            (json!({"lines": lines(0, 5)}), "inventory.purchase_line_received"),
            (json!({"lines": lines(5, 5), "currency": "USD"}), "inventory.purchase_started"),
        ] {
            refused(&app, "ada", "PUT", &own, Some(body), (409, code)).await;
        }
        let after =
            ok(&app, "ada", "PUT", &own, Some(json!({"lines": lines(4, 0), "note": "bớt"}))).await;
        assert_eq!(
            (after["lines"].as_array().unwrap().len(), &after["lines"][0]["received"]),
            (1, &json!(3))
        );
        assert_eq!(stock(&app, &house, &pan).await["ordered"], 1);
        // Hạ xuống đúng số đã về: không còn gì để chờ.
        let after = ok(&app, "ada", "PUT", &own, Some(json!({"lines": lines(3, 0)}))).await;
        assert_eq!(after["status"], "received");
        refused(
            &app,
            "ada",
            "POST",
            &format!("{own}/close"),
            None,
            (409, "inventory.purchase_closed"),
        )
        .await;

        for (come, status) in [(true, "closed"), (false, "cancelled")] {
            let body = json!({"warehouse_id": house, "lines": lines(5, 0)});
            let order = ok(&app, "ada", "POST", "/purchases", Some(body)).await;
            if come {
                let body = json!({"lines": [{"line_id": line_of(&order, &pan), "quantity": 1}]});
                assert_eq!(arrive(&app, &id(&order), body).await.0, 200);
            }
            let closed =
                ok(&app, "ada", "POST", &format!("/purchases/{}/close", id(&order)), None).await;
            assert_eq!(closed["status"], status);
        }
        assert_eq!(stock(&app, &house, &pan).await["ordered"], 0);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Kho nhánh A mua được của nhà cung cấp ở nút trên và của chính nó, không của nhánh B; mã trùng thì từ chối kể cả khi người lập không thấy cái kia.
#[tokio::test]
async fn nha_cung_cap_theo_nut() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let grants: Vec<(&str, Scope)> =
            ["inventory.read", "inventory.purchase", "inventory.write"].map(|name| (name, Scope::Subtree)).to_vec();
        let app = builder(test).member("north", 0x1, tree.a, &grants).build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let a = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let pan = goods(&app, "CHAO").await;
        let mut all = BTreeMap::new();
        for (code, org) in [("TREN", tree.root), ("A", tree.a), ("B", tree.b)] {
            let body = json!({"code": code, "name": code, "org_id": org.as_uuid()});
            all.insert(code, id(&ok(&app, "ada", "POST", "/suppliers", Some(body)).await));
        }
        let mine = json!({"code": "b", "name": "Của tôi"});
        refused(&app, "north", "POST", "/suppliers", Some(mine), (409, "inventory.supplier_code_taken")).await;
        let codes = |rows: Vec<Value>| rows.iter().map(|row| row["code"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(codes(listed(&app, "north", "/suppliers").await), ["A"]);
        assert_eq!(codes(listed(&app, "north", &format!("/suppliers?warehouse_id={a}")).await), ["A", "TREN"]);
        let order = |code: &str| json!({"warehouse_id": a, "supplier_id": all[code], "lines": [{"variant_id": pan, "quantity": 1}]});
        ok(&app, "north", "POST", "/purchases", Some(order("TREN"))).await;
        ok(&app, "north", "POST", "/purchases", Some(order("A"))).await;
        refused(&app, "north", "POST", "/purchases", Some(order("B")), (404, "inventory.supplier_not_found")).await;
        refused(&app, "north", "GET", &format!("/suppliers/{}", all["B"]), None, (404, "inventory.supplier_not_found")).await;
        let off = json!({"code": "A", "name": "A", "active": false});
        ok(&app, "north", "PUT", &format!("/suppliers/{}", all["A"]), Some(off)).await;
        refused(&app, "north", "POST", "/purchases", Some(order("A")), (409, "inventory.supplier_off")).await;
        // Thủ kho nhập được hàng về mà không đặt được hàng.
        refused(&app, "kim", "POST", "/purchases", Some(order("TREN")), (403, "permission_denied")).await;
        let b = warehouse(&app, "B", json!({"org_id": tree.b.as_uuid()})).await;
        let there = json!({"warehouse_id": b, "lines": [{"variant_id": pan, "quantity": 1}]});
        refused(&app, "north", "POST", "/purchases", Some(there.clone()), (404, "inventory.warehouse_not_found")).await;
        let there = id(&ok(&app, "ada", "POST", "/purchases", Some(there)).await);
        for (method, uri) in [("GET", ""), ("POST", "/close")] {
            refused(&app, "north", method, &format!("/purchases/{there}{uri}"), None, (404, "inventory.purchase_not_found")).await;
        }
        assert_eq!(listed(&app, "north", "/purchases").await.len(), 2);
        refused(&app, "ada", "DELETE", &format!("/warehouses/{b}"), None, (409, "inventory.warehouse_in_use")).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Quá ngày hẹn mà chưa về đủ: báo người đặt hàng một lần, hẹn lại ngày khác mà trễ nữa thì báo nữa.
#[tokio::test]
async fn tre_hen_thi_bao() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let app = builder(test).provide::<dyn Notifier>(notifier.clone()).build().await.unwrap();
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        let at = |raw: &str| Timestamp::parse_rfc3339(raw).unwrap();
        app.clock().set(at("2027-06-01T03:00:00Z"));
        let a = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let pan = goods(&app, "CHAO").await;
        let line = json!([{"variant_id": pan, "quantity": 2}]);
        let mut orders = Vec::new();
        for day in ["2027-06-01", "2027-06-02", "2027-06-09"] {
            let body = json!({"warehouse_id": a, "expected_on": day, "lines": line});
            orders.push(ok(&app, "ada", "POST", "/purchases", Some(body)).await);
        }
        drain(&app).await;
        let told = || {
            let sent = notifier.sent();
            let late = sent.iter().filter(|one| one.kind == "inventory.purchases_late");
            let units = [tree.a.as_uuid()];
            late.map(|one| FakeNotifier::content_for(one, &units).unwrap().0["late"].clone())
                .collect::<Vec<_>>()
        };
        // Hẹn hôm nay thì hôm nay chưa trễ.
        assert_eq!(told(), Vec::<Value>::new());
        new_day(&app, at("2027-06-02T17:10:00Z")).await;
        assert_eq!(told(), [json!(2)]);
        assert_eq!(listed(&app, "ada", "/purchases?expected_before=2027-06-03").await.len(), 2);
        new_day(&app, at("2027-06-03T17:10:00Z")).await;
        assert_eq!(told().len(), 1);
        let own = format!("/purchases/{}", id(&orders[0]));
        ok(&app, "ada", "PUT", &own, Some(json!({"expected_on": "2027-06-04", "lines": line})))
            .await;
        new_day(&app, at("2027-06-04T17:10:00Z")).await;
        assert_eq!(told(), [json!(2), json!(1)]);
    })
    .await
    .unwrap();
}

/// Về thừa rồi chỉ sửa ghi chú: gửi lại đúng các dòng vừa đọc.
#[tokio::test]
async fn sua_don_da_ve_thua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        let lines = json!([{"variant_id": pan, "quantity": 5}, {"variant_id": lid, "quantity": 5}]);
        let body = json!({"warehouse_id": house, "lines": lines});
        let order = ok(&app, "ada", "POST", "/purchases", Some(body)).await;
        let own = format!("/purchases/{}", id(&order));
        let come = json!({"accept_more": true, "lines": [{"line_id": order["lines"][0]["id"], "quantity": 6}]});
        let version = order["version"].as_str().unwrap();
        let (status, _) = call(&app, "ada", "POST", &format!("/inventory{own}/receive"), version, Some(come)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, answer) = call(&app, "ada", "PUT", &format!("/inventory{own}"), "*", Some(json!({"note": "gọi lại", "lines": lines}))).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["data"]["lines"][0]["received"], 6);
    })
    .await
    .unwrap();
}

/// Tỷ giá gõ nhầm làm đơn giá của đơn vượt trần một dòng: người xem được giá vốn nhận lỗi, người không xem được thì hàng vẫn vào và chưa biết giá.
#[tokio::test]
async fn ty_gia_go_nham() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        let order = json!({"warehouse_id": house, "currency": "USD", "lines": [
            {"variant_id": pan, "quantity": 1_000, "unit_cost_minor": 500_000},
            {"variant_id": lid, "quantity": 1, "unit_cost_minor": 10}]});
        let order = ok(&app, "ada", "POST", "/purchases", Some(order)).await;
        let uri = format!("/inventory/purchases/{}/receive", id(&order));
        let version = order["version"].as_str().unwrap();
        let come = json!({"exchange_rate": "2600000000", "extra_cost_minor": 700_000, "lines": [
            {"line_id": order["lines"][0]["id"], "quantity": 1_000},
            {"line_id": order["lines"][1]["id"], "quantity": 1}]});
        let (_, answer) = call(&app, "ada", "POST", &uri, version, Some(come.clone())).await;
        assert_eq!(problems(&answer), ["exchange_rate:range"], "{answer}");
        assert!(listed(&app, "ada", "/ledger").await.is_empty());
        let (status, answer) = call(&app, "kim", "POST", &uri, version, Some(come)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        for (variant, quantity) in [(&pan, 1_000), (&lid, 1)] {
            let row = stock(&app, &house, variant).await;
            assert_eq!((&row["on_hand"], &row["cost"]), (&json!(quantity), &Value::Null), "{row}");
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Lô đang tính giá bằng tiền khác (hai khách khác tiền vừa gộp): câu trả lời cho người không xem được giá là một, dù đơn giá của đơn là bao nhiêu.
#[tokio::test]
async fn lo_khac_tien_tra_loi_nhu_nhau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let mut answers = Vec::new();
        for (sku, agreed) in [("RE", 1_i64), ("DAT", 99_000_000_000)] {
            let pan = goods(&app, sku).await;
            post(&app, priced(&house, &pan, 1, 100)).await;
            let write = app.default_tenant().db().begin_write().await.unwrap();
            let euro = write.update::<Lot>().set(Lot::COST_CURRENCY, Some("EUR".to_owned()));
            euro.filter(Lot::VARIANT_ID.eq(uuid(&pan))).exec().await.unwrap();
            write.commit().await.unwrap();
            let order = json!({"warehouse_id": house, "currency": "USD", "lines": [
                {"variant_id": pan, "quantity": 1_000, "unit_cost_minor": agreed}]});
            let order = ok(&app, "ada", "POST", "/purchases", Some(order)).await;
            let uri = format!("/inventory/purchases/{}/receive", id(&order));
            let version = order["version"].as_str().unwrap();
            let come = json!({"exchange_rate": "26000", "lines": [{"line_id": order["lines"][0]["id"], "quantity": 1_000}]});
            let (status, answer) = call(&app, "kim", "POST", &uri, version, Some(come)).await;
            answers.push((status.as_u16(), answer["errors"].clone()));
        }
        assert_eq!(answers[0], answers[1]);
        assert_eq!(answers[0].0, 422);
    })
    .await
    .unwrap();
}
