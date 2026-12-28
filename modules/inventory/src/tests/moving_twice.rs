//! Tách, gộp ở các ca khó: hàng của nút trên, hai lần tách rồi gộp con trước cha, khác tiền tệ, trùng mã kho, trùng số sê-ri.

use autoxide_kernel::access::Principal;

use super::rejoin::{BIG, World};
use super::*;

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(ADA), everything().into_iter().map(str::to_owned))
}

async fn raw(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let (status, answer) = call(app, who, method, &format!("/inventory{uri}"), "*", body).await;
    (status.as_u16(), answer)
}

async fn receive_order(app: &TestApp, who: &str, order: &str, more: Value) -> (u16, Value) {
    let uri = format!("/inventory/purchases/{order}");
    let (status, seen) = call(app, who, "GET", &uri, "*", None).await;
    assert!(status.is_success(), "{seen}");
    let version = seen["data"]["version"].as_str().unwrap().to_owned();
    let mut body = json!({"lines": [{"line_id": seen["data"]["lines"][0]["id"], "quantity": 1}]});
    for (name, value) in more.as_object().unwrap() {
        if name == "quantity" {
            body["lines"][0]["quantity"] = value.clone()
        } else {
            body[name] = value.clone()
        }
    }
    let (status, answer) =
        call(app, who, "POST", &format!("{uri}/receive"), &version, Some(body)).await;
    (status.as_u16(), answer)
}

/// Tách nhánh có tồn của hàng ở nút trên: ở khách mới vẫn xuất, đếm, chuyển được cho tới hết.
#[tokio::test]
async fn hang_nut_tren_dua_ra_duoc() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let north = world.split().await;
        orders(app).release(&north, Actor::system(), named(BIG)).await.unwrap();
        let other = json!({"code": "MOI", "name": "Mới", "org_id": world.tree.a.as_uuid()});
        let other = id(&ok(app, "north", "POST", "/warehouses", Some(other)).await);
        let rows = listed(app, "north", "/stock").await;
        assert_eq!((rows[0]["on_hand"].clone(), rows[0]["available"].clone()), (json!(3), json!(3)), "{rows:?}");
        let count = id(&ok(app, "north", "POST", "/counts", Some(json!({"warehouse_id": world.branch}))).await);
        let issue = json!({"warehouse_id": world.branch, "kind": "issue", "reason": "internal_use", "lines": [{"variant_id": world.pan, "quantity": 1}]});
        let sending = json!({"from_warehouse_id": world.branch, "to_warehouse_id": other, "lines": [{"variant_id": world.pan, "quantity": 1}]});
        ok(app, "north", "POST", "/movements", Some(issue)).await;
        ok(app, "north", "POST", "/transfers", Some(sending)).await;
        // Nhập thêm, giữ cho đơn mới thì không: khách này không bán hàng đó.
        let more = receipt(&world.branch, &world.pan, 1);
        refused(app, "north", "POST", "/movements", Some(more), (404, "inventory.variant_not_found")).await;
        let lines = json!({"lines": [{"variant_id": world.pan, "counted": 0}]});
        ok(app, "north", "PUT", &format!("/counts/{count}/lines"), Some(lines)).await;
        ok(app, "north", "POST", &format!("/counts/{count}/post"), Some(json!({}))).await;
        let there = |house: &str| format!("/warehouses/{house}/stock/{}", world.pan);
        assert_eq!(ok(app, "north", "GET", &there(&world.branch), None).await["on_hand"], 0);
        // Chưa từng có hàng đó ở kho này thì vẫn là không có.
        let none = json!({"warehouse_id": other, "reason": "loss", "lines": [{"variant_id": Uuid::now_v7(), "quantity": -1}]});
        refused(app, "north", "POST", "/adjustments", Some(none), (404, "inventory.variant_not_found")).await;
        audit_tenant(&north).await;
        world.merge().await;
    })
    .await
    .unwrap();
}

/// Hai khách lập kho cùng mã trong lúc tách: đổi mã một bên thì gộp được.
#[tokio::test]
async fn gop_khi_trung_ma_kho() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        world.split().await;
        for who in ["ada", "north"] {
            let org = if who == "ada" { world.tree.root } else { world.tree.a };
            ok(app, who, "POST", "/warehouses", Some(json!({"code": "KHO2", "name": "Hai", "org_id": org.as_uuid()}))).await;
        }
        // Mã kho duy nhất trong một khách: đổi mã ở một bên rồi gộp.
        assert!(app.merge_tenant("acme-a", "acme", world.tree.root).await.is_err());
        let house = listed(app, "north", "/warehouses").await;
        let house = id(house.iter().find(|one| one["code"] == "KHO2").unwrap());
        let other = json!({"code": "KHO3", "name": "Hai", "active": true, "priority": 9, "serves": "own_unit", "allow_backorder": false});
        ok(app, "north", "PUT", &format!("/warehouses/{house}"), Some(other)).await;
        world.merge().await;
        assert_eq!(listed(app, "ada", "/warehouses").await.len(), 4);
    })
    .await
    .unwrap();
}

/// Tách hai lần (gốc → A → A1) với mọi thứ dở dang, gộp nhánh CON trước nhánh CHA, rồi làm nốt mọi việc.
#[tokio::test]
async fn tach_hai_lan_gop_con_truoc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("APP_CATALOG_LAW_PACK", "none")
            .tenant("acme").placement("spare").placement("spare2")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(content::module()).module(::catalog::module()).module(crate::module())
            .build().await.unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        let house = |org: OrgId, priority: i32| json!({"org_id": org.as_uuid(), "serves": "everyone", "priority": priority});
        let low = warehouse(&app, "THAP", house(tree.a1, 1)).await;
        let mid = warehouse(&app, "GIUA", house(tree.a, 2)).await;
        let top = warehouse(&app, "GOC", house(tree.root, 3)).await;
        let pan = goods_at(&app, "CHAO", None, json!({})).await;
        let own = goods_at(&app, "RIENG", Some(tree.a), json!({})).await;
        for one in [&low, &mid, &top] {
            post(&app, priced(one, &pan, 13, 100)).await;
        }
        // Lần giữ nằm ở cả ba kho: mỗi kho 3 cái.
        let supplier = id(&ok(&app, "ada", "POST", "/suppliers", Some(json!({"code": "NCC", "name": "Tổng", "org_id": tree.root.as_uuid()}))).await);
        let mut orders_made = Vec::new();
        for one in [&low, &mid, &top] {
            let body = json!({"key": "po", "warehouse_id": one, "supplier_id": supplier, "lines": [{"variant_id": pan, "quantity": 4, "unit_cost_minor": 90}]});
            orders_made.push(id(&ok(&app, "ada", "POST", "/purchases", Some(body)).await));
        }
        let send = async |from: &str, to: &str| {
            let body = json!({"key": format!("{from}{to}"), "from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 5}]});
            let sent = ok(&app, "ada", "POST", "/transfers", Some(body)).await;
            let some = json!({"lines": [{"line_id": sent["lines"][0]["id"], "received": 2}]});
            part_came(&app, "ada", &id(&sent), some).await;
            id(&sent)
        };
        let ways = [send(&low, &mid).await, send(&mid, &top).await, send(&top, &low).await, send(&low, &top).await];
        // Thừa, chưa giải quyết: từ gốc xuống A1.
        let odd = json!({"from_warehouse_id": top, "to_warehouse_id": low, "lines": [{"variant_id": pan, "quantity": 1}]});
        let odd = ok(&app, "ada", "POST", "/transfers", Some(odd)).await;
        let extra = json!({"accept_extra": true, "lines": [{"line_id": odd["lines"][0]["id"], "received": 2}]});
        ok(&app, "ada", "POST", &format!("/transfers/{}/receive", id(&odd)), Some(extra)).await;
        let total = async || {
            let mut all = 0;
            for one in [&low, &mid, &top] { all += numbers(&app, one, &pan).await.0; }
            all
        };
        let before = total().await;
        let all_free = before - 2;
        let lines = [of(&pan, all_free)];
        let request = HoldRequest::new(named(BIG), tree.a1, &lines);
        let held = orders(&app).hold(&acme, Actor::system(), request).await.unwrap();
        let Held::Held(held) = held else { panic!("{held:?}") };
        assert_eq!(held.lines.iter().map(|line| line.warehouse_id).collect::<std::collections::BTreeSet<_>>().len(), 3, "{held:?}");
        let part = [of(&pan, 4)];
        orders(&app).commit_part(&acme, Actor::system(), named(BIG), "p1", &part).await.unwrap();
        audit_tenant(&acme).await;

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        // Nhà cung cấp mới của khách A, nhánh con dùng.
        let second = id(&ok(&app, "north", "POST", "/suppliers", Some(json!({"code": "MOI", "name": "Của A", "org_id": tree.a.as_uuid()}))).await);
        let body = json!({"warehouse_id": low, "supplier_id": second, "lines": [{"variant_id": own, "quantity": 4}]});
        ok(&app, "north", "POST", "/purchases", Some(body)).await;
        let body = json!({"warehouse_id": mid, "supplier_id": second, "lines": [{"variant_id": own, "quantity": 4}]});
        ok(&app, "north", "POST", "/purchases", Some(body)).await;
        audit_tenant(&north).await;
        let kid = app.split_tenant("acme-a", tree.a1, "acme-a1", "spare2").await.unwrap();
        app.users().set("kid", boss().in_tenant(kid.id()));
        for tenant in [&acme, &north, &kid] {
            audit_tenant(tenant).await;
            // Gọi lại phần cũ: không trừ thêm ở đâu.
            orders(&app).commit_part(tenant, Actor::system(), named(BIG), "p1", &part).await.unwrap();
            audit_tenant(tenant).await;
        }
        // Mỗi khách sửa bản nhà cung cấp của mình.
        for who in ["ada", "north", "kid"] {
            ok(&app, who, "PUT", &format!("/suppliers/{supplier}"), Some(json!({"code": format!("NCC-{who}").to_uppercase(), "name": who, "active": who != "kid"}))).await;
        }
        let gone = orders(&app).commit(&kid, Actor::system(), named(BIG)).await.unwrap();
        assert!(gone.is_incomplete());
        // Giải quyết phiếu thừa khi kho đến đã đi.
        ok(&app, "ada", "POST", &format!("/transfers/{}/settle", id(&odd)), Some(json!({"deduct_extra": true}))).await;
        audit_tenant(&acme).await;

        app.merge_tenant("acme-a1", "acme", tree.root).await.unwrap();
        drain(&app).await;
        audit_tenant(&acme).await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(&app).await;
        audit_tenant(&acme).await;
        let hold = orders(&app).find_hold(&acme, named(BIG)).await.unwrap().unwrap();
        assert!(!hold.is_incomplete(), "{hold:?}");
        orders(&app).commit(&acme, Actor::system(), named(BIG)).await.unwrap();
        for way in &ways {
            let done = ok(&app, "ada", "POST", &format!("/transfers/{way}/receive"), Some(json!({}))).await;
            assert_eq!((&done["status"], &done["discrepancy"]), (&json!("received"), &json!(false)));
        }
        for order in &orders_made {
            let (status, answer) = receive_order(&app, "ada", order, json!({"quantity": 4})).await;
            assert_eq!(status, 200, "{answer}");
        }
        audit_tenant(&acme).await;
        // 39 cái ban đầu, một cái thừa đã trừ bù, 12 cái mua về, trừ đơn.
        assert_eq!(total().await, 39 + 12 - all_free);
    })
    .await
    .unwrap();
}

/// Giao phần `p1` khi lần giữ chỉ nằm ở kho nhánh, thêm hàng lấy ở kho tổng, tách, gọi lại `p1` ở khách cũ.
#[tokio::test]
async fn goi_lai_phan_cu_sau_khi_doi_va_tach() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        orders(&world.app).release(&world.acme, Actor::system(), named(BIG)).await.unwrap();
        let key = "orders:nho";
        let hold = |quantity: i64| [of(&world.pan, quantity)];
        let two = hold(2);
        let request = HoldRequest::new(named(key), world.tree.root, &two);
        assert!(matches!(
            orders(&world.app).hold(&world.acme, Actor::system(), request).await.unwrap(),
            Held::Held(_)
        ));
        let one = hold(1);
        orders(&world.app)
            .commit_part(&world.acme, Actor::system(), named(key), "p1", &one)
            .await
            .unwrap();
        let five = hold(5);
        let request = HoldRequest::new(named(key), world.tree.root, &five);
        assert!(matches!(
            orders(&world.app).change(&world.acme, Actor::system(), request).await.unwrap(),
            Held::Held(_)
        ));
        let north = world.split().await;
        let before = numbers(&world.app, &world.top, &world.pan).await;
        let again = orders(&world.app)
            .commit_part(&world.acme, Actor::system(), named(key), "p1", &one)
            .await;
        let after = numbers(&world.app, &world.top, &world.pan).await;
        audit_tenant(&north).await;
        audit_tenant(&world.acme).await;
        assert_eq!(
            before,
            after,
            "GỌI LẠI PHẦN CŨ MÀ TRỪ THÊM: {:?}",
            again.map(|hold| hold.lines)
        );
    })
    .await
    .unwrap();
}

/// Khách mới bán bằng USD, đơn mua đã về một phần, gộp vào khách VND: nhận nốt được không.
#[tokio::test]
async fn gop_khac_tien_nhan_not_don_mua() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let own = goods_at(app, "RIENG", Some(world.tree.a), json!({})).await;
        let north = world.split().await;
        let set = app.put("/api/v1/kernel/settings/catalog.currency").token("north").json(json!({"value": "USD"})).send().await.unwrap();
        assert!(set.status_code().is_success(), "{}", set.text());
        let order = json!({"warehouse_id": world.branch, "lines": [{"variant_id": own, "quantity": 4, "unit_cost_minor": 1_000}]});
        let order = id(&ok(app, "north", "POST", "/purchases", Some(order)).await);
        assert_eq!(receive_order(app, "north", &order, json!({"quantity": 2})).await.0, 200);
        audit_tenant(&north).await;
        world.merge().await;
        // Lô còn giá bằng USD: không cộng tiền VND vào được.
        let more = json!({"quantity": 1, "exchange_rate": "25000"});
        let (status, answer) = receive_order(app, "ada", &order, more).await;
        assert_eq!((status, problems(&answer)), (422, vec!["lines.0.unit_cost_minor:currency".to_owned()]));
        // Cách gỡ: khai lại giá cả lô bằng tiền của khách nhận.
        let fix = json!({"warehouse_id": world.branch, "currency": "VND", "lines": [{"variant_id": own, "unit_cost_minor": 250_000}]});
        ok(app, "ada", "POST", "/costs", Some(fix)).await;
        let more = json!({"quantity": 1, "exchange_rate": "25000"});
        assert_eq!(receive_order(app, "ada", &order, more).await.0, 200);
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}

/// Cùng một số sê-ri ở hai kho sau khi gộp: chuyển từ kho này sang kho kia rồi gỡ được không.
#[tokio::test]
async fn se_ri_trung_van_go_duoc() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        orders(app).release(&world.acme, Actor::system(), named(BIG)).await.unwrap();
        world.split().await;
        // Hàng của nút trên: khách mới không cần `catalog` để ghi số.
        for (who, house) in [("ada", &world.top), ("north", &world.branch)] {
            let (status, answer) = raw(app, who, "POST", "/serials", Some(json!({"warehouse_id": house, "variant_id": world.pan, "serials": ["SN"]}))).await;
            assert_eq!(status, 200, "{answer}");
        }
        world.merge().await;
        let body = json!({"from_warehouse_id": world.branch, "to_warehouse_id": world.top, "lines": [{"variant_id": world.pan, "quantity": 1, "serials": ["SN"]}]});
        let sent = id(&ok(app, "ada", "POST", "/transfers", Some(body)).await);
        refused(app, "ada", "POST", &format!("/transfers/{sent}/receive"), Some(json!({})), (409, "inventory.serial_in_stock")).await;
        ok(app, "ada", "POST", "/serials/remove", Some(json!({"warehouse_id": world.top, "variant_id": world.pan, "serials": ["SN"]}))).await;
        ok(app, "ada", "POST", &format!("/transfers/{sent}/receive"), Some(json!({}))).await;
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}
