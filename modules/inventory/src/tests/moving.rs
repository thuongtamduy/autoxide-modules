//! Tách nhánh rồi gộp về khi phiếu của phần này đang dở: phiếu chuyển nhận một phần, đơn mua chờ hàng, chiếc đã chọn cho đơn, lần giữ giao một phần, khoá
//! gọi lại. Bên nào cũng làm nốt được phần của mình, gộp về không bị chặn, sổ khớp ở mỗi bước.

use super::rejoin::{BIG, World};
use super::*;
use crate::api::HoldStatus;
use crate::entity::Supplier;

async fn send(world: &World, from: &str, to: &str, quantity: i64) -> Value {
    let body = json!({"key": format!("{from}-{quantity}"), "from_warehouse_id": from, "to_warehouse_id": to,
        "lines": [{"variant_id": world.pan, "quantity": quantity}]});
    ok(&world.app, "ada", "POST", "/transfers", Some(body)).await
}

fn some(sent: &Value, received: i64, more: bool) -> Option<Value> {
    Some(
        json!({"more_coming": more, "lines": [{"line_id": sent["lines"][0]["id"], "received": received}]}),
    )
}

#[tokio::test]
async fn phieu_nhan_mot_phan_qua_luot_tach() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        for house in [&world.branch, &world.top] {
            post(app, priced(house, &world.pan, 20, 100)).await;
        }
        let uri = |sent: &Value, command: &str| format!("/transfers/{}/{command}", id(sent));
        // Nhánh gửi lên: một phiếu để nguyên, một phiếu bên gửi xác nhận là hàng đã sang khách kia. Kho tổng gửi xuống: như vậy.
        let (up, up_gone) = (send(&world, &world.branch, &world.top, 6).await, send(&world, &world.branch, &world.top, 5).await);
        let (down, down_gone) = (send(&world, &world.top, &world.branch, 4).await, send(&world, &world.top, &world.branch, 3).await);
        for sent in [&up, &up_gone, &down, &down_gone] {
            part_came(app, "ada", &id(sent), some(sent, 2, true).unwrap()).await;
        }
        // Nhận thiếu, chưa ai giải quyết.
        let odd = send(&world, &world.branch, &world.top, 7).await;
        ok(app, "ada", "POST", &uri(&odd, "receive"), some(&odd, 6, false)).await;
        // 3 + 20 - 6 - 5 - 7 + 2 + 2 ở nhánh; 4 + 20 - 4 - 3 + 2 + 2 + 6 ở kho tổng.
        assert_eq!(world.both().await, [(9, 3), (27, 2)]);
        let north = world.split().await;
        // Gọi lại lệnh gửi cũ ở khách mới: vẫn phiếu đó, dù kho đến không còn ở đây.
        let body = json!({"key": format!("{}-6", world.branch), "from_warehouse_id": world.branch, "to_warehouse_id": world.top,
            "lines": [{"variant_id": world.pan, "quantity": 6}]});
        assert_eq!(ok(app, "north", "POST", "/transfers", Some(body)).await["id"], up["id"]);
        // Kho đến không còn ở khách này: không ai ở đây nhận được.
        for (who, sent) in [("north", &up_gone), ("ada", &down_gone)] {
            let (status, answer) = call(app, who, "POST", &format!("/inventory{}", uri(sent, "receive")), "*", Some(json!({}))).await;
            assert!((400..500).contains(&status.as_u16()), "{who}: {answer}");
        }
        refused(app, "ada", "GET", &format!("/transfers/{}", id(&up)), None, (404, "inventory.transfer_not_found")).await;
        // Một cái của phiếu lên tìm thấy ở kho đi; phần còn lại đã giao.
        let found = json!({"returned": [{"line_id": up_gone["lines"][0]["id"], "quantity": 1}]});
        let done = ok(app, "north", "POST", &uri(&up_gone, "settle"), Some(found)).await;
        assert_eq!((&done["status"], &done["lines"][0]["returned"], &done["lines"][0]["lost"]), (&json!("handed_over"), &json!(1), &json!(2)));
        let done = ok(app, "ada", "POST", &uri(&down_gone, "settle"), Some(json!({}))).await;
        assert_eq!((&done["status"], &done["lines"][0]["lost"]), (&json!("handed_over"), &json!(1)));
        ok(app, "north", "POST", &uri(&odd, "settle"), Some(json!({}))).await;
        // Gọi lại lệnh gửi cũ ở khách mới: vẫn phiếu cũ, không gửi thêm.
        let again = json!({"key": format!("{}-6", world.branch), "from_warehouse_id": world.branch, "to_warehouse_id": world.top, "lines": [{"variant_id": world.pan, "quantity": 6}]});
        let (status, answer) = call(app, "north", "POST", "/inventory/transfers", "*", Some(again)).await;
        assert!(status.is_client_error() || id(&answer["data"]) == id(&up), "{answer}");
        audit_tenant(&north).await;
        audit_tenant(&world.acme).await;
        world.merge().await;
        assert_eq!(world.both().await, [(10, 3), (27, 2)]);
        for sent in [&up_gone, &down_gone, &odd] {
            refused(app, "ada", "POST", &uri(sent, "receive"), Some(json!({})), (409, "inventory.transfer_closed")).await;
        }
        // Hai phiếu để nguyên: nhận nốt phần còn trên đường.
        for sent in [&up, &down] {
            let got = ok(app, "ada", "POST", &uri(sent, "receive"), Some(json!({}))).await;
            assert_eq!((&got["status"], &got["discrepancy"]), (&json!("received"), &json!(false)));
        }
        assert_eq!(world.both().await, [(12, 3), (31, 2)]);
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}

/// Đơn mua của kho nhánh với nhà cung cấp ở nút gốc: sang khách mới thì nhà cung cấp đi cùng bản chép, nhận hàng được; gộp về còn một nhà cung cấp.
#[tokio::test]
async fn don_mua_qua_luot_tach() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let supplier = json!({"code": "NCC", "name": "Tổng", "org_id": world.tree.root.as_uuid()});
        let supplier = id(&ok(app, "ada", "POST", "/suppliers", Some(supplier)).await);
        let own = json!({"code": "RIENG", "name": "Của nhánh", "org_id": world.tree.a.as_uuid()});
        ok(app, "ada", "POST", "/suppliers", Some(own)).await;
        let branded = goods_at(app, "RIENG", Some(world.tree.a), json!({})).await;
        let order = |house: &str, key: &str, variant: &str| {
            json!({"key": key, "warehouse_id": house, "supplier_id": supplier, "expected_on": "2020-01-01",
                "lines": [{"variant_id": variant, "quantity": 9, "unit_cost_minor": 50}]})
        };
        let there = order(&world.branch, "a", &branded);
        let there = ok(app, "ada", "POST", "/purchases", Some(there)).await;
        let here = order(&world.top, "b", &world.pan);
        let here = ok(app, "ada", "POST", "/purchases", Some(here)).await;
        // Hàng của nút trên ở lại khách cũ: khách mới chưa nhận được nó, gộp về thì nhận tiếp.
        let shared = order(&world.branch, "c", &world.pan);
        let shared = ok(app, "ada", "POST", "/purchases", Some(shared)).await;
        let receive = async |who: &str, order: &Value, quantity: i64| {
            let uri = format!("/inventory/purchases/{}", id(order));
            let (status, seen) = call(app, who, "GET", &uri, "*", None).await;
            assert!(status.is_success(), "{seen}");
            let body = json!({"lines": [{"line_id": order["lines"][0]["id"], "quantity": quantity}]});
            let version = seen["data"]["version"].as_str().unwrap();
            call(app, who, "POST", &format!("{uri}/receive"), version, Some(body)).await.0.as_u16()
        };
        assert_eq!(receive("ada", &there, 2).await, 200);
        let north = world.split().await;
        assert_eq!(listed(app, "north", "/suppliers").await.len(), 2);
        assert_eq!(listed(app, "ada", "/suppliers").await.len(), 1);
        refused(app, "ada", "GET", &format!("/purchases/{}", id(&there)), None, (404, "inventory.purchase_not_found")).await;
        assert_eq!((receive("north", &there, 3).await, receive("ada", &here, 1).await), (200, 200));
        assert_eq!(receive("north", &shared, 1).await, 404);
        // Khoá cũ ở khách mới: vẫn đơn cũ.
        let again = ok(app, "north", "POST", "/purchases", Some(order(&world.branch, "a", &branded))).await;
        assert_eq!(id(&again), id(&there));
        // Hai bên lập nhà cung cấp trùng mã trong lúc tách: gộp vẫn được.
        for who in ["ada", "north"] {
            let (status, _) = call(app, who, "POST", "/inventory/suppliers", "*", Some(json!({"code": "MOI", "name": who}))).await;
            assert_eq!(status, StatusCode::CREATED);
        }
        audit_tenant(&north).await;
        world.merge().await;
        let read = world.acme.db().read_latest();
        let kept = read.find::<Supplier>().filter(Supplier::ID.eq(uuid(&supplier))).count().await.unwrap();
        assert_eq!((kept, listed(app, "ada", "/suppliers").await.len()), (1, 4));
        assert_eq!((receive("ada", &there, 4).await, receive("ada", &here, 8).await), (200, 200));
        assert_eq!(receive("ada", &shared, 9).await, 200);
        let done = ok(app, "ada", "GET", &format!("/purchases/{}", id(&there)), None).await;
        assert_eq!((&done["status"], &done["supplier"]["code"]), (&json!("received"), &json!("NCC")));
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}

/// Chiếc đã chọn cho đơn đi theo kho của nó; cùng một số được ghi ở cả hai khách trong lúc tách thì gộp vẫn được, và mỗi kho vẫn xuất được chiếc của mình.
#[tokio::test]
async fn so_se_ri_qua_luot_tach() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let numbered = async |who: &str, house: &str, codes: Value| {
            let body = json!({"warehouse_id": house, "variant_id": world.pan, "serials": codes});
            let (status, answer) = call(app, who, "POST", "/inventory/serials", "*", Some(body)).await;
            assert!(status.is_success(), "{answer}");
        };
        numbered("ada", &world.branch, json!(["A", "B", "C"])).await;
        let held = world.find(&world.acme, BIG).await;
        let pick = format!("/holds/{}/serials", held.id);
        let these = json!({"warehouse_id": world.branch, "lines": [{"variant_id": world.pan, "serials": ["A", "B", "C"]}]});
        ok(app, "ada", "PUT", &pick, Some(these)).await;
        // Một chiếc đang trên đường từ kho tổng xuống nhánh.
        post(app, receipt(&world.top, &world.pan, 1)).await;
        numbered("ada", &world.top, json!(["D"])).await;
        let body = json!({"from_warehouse_id": world.top, "to_warehouse_id": world.branch, "lines": [{"variant_id": world.pan, "quantity": 1, "serials": ["D"]}]});
        let sent = id(&ok(app, "ada", "POST", "/transfers", Some(body)).await);
        let north = world.split().await;
        // Khách kia không thấy số ở đây, nên ghi được cùng số.
        numbered("ada", &world.top, json!(["A"])).await;
        assert_eq!(listed(app, "ada", "/serials?code=A").await.len(), 1);
        let gone = world.commit(&north).await.unwrap();
        assert_eq!(gone.lines[0].status, HoldStatus::Committed);
        assert_eq!(listed(app, "north", "/serials?state=sold").await.len(), 3);
        audit_tenant(&north).await;
        world.merge().await;
        assert_eq!(listed(app, "ada", "/serials?code=A").await.len(), 2);
        ok(app, "ada", "POST", &format!("/transfers/{sent}/receive"), Some(json!({}))).await;
        assert_eq!(listed(app, "ada", &format!("/serials?warehouse_id={}&state=in_stock", world.branch)).await.len(), 1);
        world.commit(&world.acme).await.unwrap();
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}

/// Lần giữ đã giao một phần trước khi tách: gọi lại lệnh cũ ở bên nào cũng không trừ thêm, giao tiếp phần của mình thì được, đổi đơn thì phải đợi gộp.
#[tokio::test]
async fn giao_mot_phan_qua_luot_tach() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let part = async |tenant: &TenantContext, key: &str, quantity: i64| {
            let lines = [of(&world.pan, quantity)];
            let answer = orders(&world.app)
                .commit_part(tenant, Actor::system(), named(BIG), key, &lines)
                .await;
            answer.map_err(|error| error.code().to_owned())
        };
        let change = async |tenant: &TenantContext, quantity: i64| {
            let lines = [of(&world.pan, quantity)];
            let request = HoldRequest::new(named(BIG), world.tree.a, &lines);
            let answer = orders(&world.app).change(tenant, Actor::system(), request).await;
            answer.map_err(|error| error.code().to_owned())
        };
        part(&world.acme, "p1", 2).await.unwrap();
        let after = world.both().await;
        assert_eq!(after.iter().map(|house| house.1).sum::<i64>(), 3);
        let north = world.split().await;
        for tenant in [&world.acme, &north] {
            assert!(part(tenant, "p1", 2).await.is_ok());
            assert!(change(tenant, 4).await.is_err());
            audit_tenant(tenant).await;
        }
        world.merge().await;
        assert_eq!(world.both().await, after);
        assert!(part(&world.acme, "p1", 2).await.is_ok());
        assert_eq!(world.both().await, after);
        let gone = part(&world.acme, "p2", 1).await.unwrap();
        assert_eq!((gone.status, gone.is_incomplete()), (HoldStatus::Held, false));
        assert!(matches!(change(&world.acme, 4).await, Ok(Held::Held(_))));
        let gone = world.commit(&world.acme).await.unwrap();
        assert_eq!((gone.status, gone.is_incomplete()), (HoldStatus::Committed, false));
        assert_eq!(world.both().await.iter().map(|house| house.0).sum::<i64>(), 3);
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}
