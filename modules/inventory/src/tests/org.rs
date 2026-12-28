//! Cách ly: người của chi nhánh này không thấy, không đụng tới kho của chi nhánh kia; khách này không thấy gì của khách kia.

use autoxide_kernel::access::Scope;
use autoxide_testkit::{branch_leak_check, cursor_leak_check, leak_check};

use super::*;

/// `north` ở nhánh A, `south` ở nhánh B, `store` ở A1: đủ quyền kho trong nhánh của mình.
async fn branches(test: &TestDatabase) -> (TestApp, Tree) {
    let tree = Tree::planned();
    let grants: Vec<(&str, Scope)> =
        ALL.iter().chain(&["catalog.read"]).map(|name| (*name, Scope::Subtree)).collect();
    let app = builder(test)
        .member("north", 0x1, tree.a, &grants)
        .member("south", 0x2, tree.b, &grants)
        .member("store", 0x3, tree.a1, &grants)
        .build()
        .await
        .unwrap();
    let tree = tree.plant(&app.default_tenant()).await;
    (app, tree)
}

const MARKER: &str = "BI-MAT-NHANH-A";

#[tokio::test]
async fn nhanh_nay_khong_thay_kho_nhanh_kia() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let shared = goods(&app, "CHUNG").await;
        let milk = milk(&app, "SUA").await;
        let house = json!({"code": MARKER, "name": MARKER, "address": MARKER, "org_id": tree.a.as_uuid()});
        let house = id(&ok(&app, "north", "POST", "/warehouses", Some(house)).await);
        let below = warehouse(&app, "A1", json!({"org_id": tree.a1.as_uuid()})).await;
        let other = warehouse(&app, "B", json!({"org_id": tree.b.as_uuid()})).await;
        let top = warehouse(&app, "TONG", json!({})).await;
        let mut body = receipt(&house, &shared, 9);
        (body["reference"], body["note"]) = (json!(MARKER), json!(MARKER));
        let movement = ok(&app, "north", "POST", "/movements", Some(body)).await;
        ok(&app, "north", "POST", "/movements", Some(lot_receipt(&house, &milk, 9, MARKER, "2099-01-01"))).await;
        let held = json!({"key": MARKER, "org_id": tree.a.as_uuid(), "lines": [{"variant_id": shared, "quantity": 1}]});
        let held = ok(&app, "north", "POST", "/holds", Some(held)).await;
        let sent = json!({"from_warehouse_id": house, "to_warehouse_id": below, "reference": MARKER, "note": MARKER, "lines": [{"variant_id": milk, "quantity": 1}]});
        let sent = ok(&app, "north", "POST", "/transfers", Some(sent)).await;
        let count = json!({"warehouse_id": house, "reference": MARKER, "note": MARKER});
        let count = ok(&app, "north", "POST", "/counts", Some(count)).await;
        let line = json!({"lines": [{"variant_id": milk, "counted": 1, "lot": {"code": MARKER}}]});
        ok(&app, "north", "PUT", &format!("/counts/{}/lines", id(&count)), Some(line)).await;

        for value in [&json!({"id": house}), &movement, &held, &sent, &count] {
            let ids = [("id", id(value)), ("variant_id", shared.clone())];
            let leaks = branch_leak_check(&app, "south", MARKER, &ids).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
        }
        // Mọi lệnh trên thứ của nhánh kia: như không có.
        let (wh, tr, co, ho) = ("inventory.warehouse_not_found", "inventory.transfer_not_found", "inventory.count_not_found", "inventory.hold_not_found");
        let put = json!({"code": "X", "name": "x", "active": false, "priority": 1, "serves": "everyone", "allow_backorder": true});
        let moving = |from: &str, to: &str| json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": shared, "quantity": 1}]});
        let back = json!({"key": "r", "lines": [{"variant_id": shared, "quantity": 1}]});
        for (method, uri, body, code) in [
            ("PUT", format!("/warehouses/{house}"), Some(put), wh),
            ("DELETE", format!("/warehouses/{house}"), None, wh),
            ("GET", format!("/warehouses/{house}/stock/{shared}"), None, wh),
            ("PUT", format!("/warehouses/{house}/stock/{shared}/settings"), Some(json!({"low_threshold": 1})), wh),
            ("GET", format!("/transfer-destinations?from_warehouse_id={house}"), None, wh),
            ("POST", "/movements".to_owned(), Some(receipt(&house, &shared, 1)), wh),
            ("POST", "/movements".to_owned(), Some(adjustment(&house, &shared, -1)), wh),
            ("POST", "/transfers".to_owned(), Some(moving(&house, &other)), wh),
            ("POST", "/transfers".to_owned(), Some(moving(&other, &house)), wh),
            ("POST", format!("/transfers/{}/receive", id(&sent)), Some(json!({})), tr),
            ("POST", format!("/transfers/{}/cancel", id(&sent)), None, tr),
            ("POST", "/counts".to_owned(), Some(json!({"warehouse_id": house})), wh),
            ("PUT", format!("/counts/{}/lines", id(&count)), Some(json!({"lines": [{"variant_id": shared, "counted": 0}]})), co),
            ("POST", format!("/counts/{}/post", id(&count)), Some(json!({})), co),
            ("POST", format!("/counts/{}/cancel", id(&count)), None, co),
            ("POST", format!("/holds/{}/release", id(&held)), None, ho),
            ("POST", format!("/holds/{}/commit", id(&held)), None, ho),
            ("POST", format!("/holds/{}/keep", id(&held)), Some(json!({})), ho),
            ("POST", format!("/holds/{}/returns", id(&held)), Some(back), ho),
        ] {
            refused(&app, "south", method, &uri, body, (404, code)).await;
        }
        for uri in ["/warehouses", "/stock", "/ledger", "/lots", "/holds", "/transfers", "/transfers?direction=outgoing", "/counts"] {
            let and = if uri.contains('?') { '&' } else { '?' };
            let (_, page) = call(&app, "south", "GET", &format!("/inventory{uri}{and}count=true"), "*", None).await;
            // `south` chỉ có đúng kho của mình.
            let own = usize::from(uri == "/warehouses");
            assert_eq!(page["data"].as_array().unwrap().len(), own, "{uri}: {page}");
            assert_eq!(page["pagination"]["total"], own, "{uri}");
        }
        // Hỏi tồn, giữ hàng cho nơi bán của nhánh khác.
        let uri = format!("/availability?variant_ids={shared}&org_id={}", tree.a.as_uuid());
        assert_eq!(call(&app, "south", "GET", &format!("/inventory{uri}"), "*", None).await.0, StatusCode::FORBIDDEN);
        let theirs = json!({"key": "x", "org_id": tree.a.as_uuid(), "lines": [{"variant_id": shared, "quantity": 1}]});
        refused(&app, "south", "POST", "/holds", Some(theirs), (403, "org_out_of_scope")).await;
        // Ở nơi bán của mình, nêu thẳng kho nhánh kia: kho đó không phục vụ nơi này.
        let theirs = json!({"key": "x", "org_id": tree.b.as_uuid(), "warehouse_id": house, "lines": [{"variant_id": shared, "quantity": 1}]});
        refused(&app, "south", "POST", "/holds", Some(theirs), (404, wh)).await;
        // Kho ở nút dưới của nhánh mình thì thấy; kho nút trên thì không thấy tồn, nhưng gửi hàng về được.
        let (_, page) = call(&app, "north", "GET", "/inventory/warehouses?count=true", "*", None).await;
        assert_eq!(page["pagination"]["total"], 2);
        refused(&app, "north", "GET", &format!("/warehouses/{top}"), None, (404, wh)).await;
        let (_, page) = call(&app, "north", "GET", &format!("/inventory/transfer-destinations?from_warehouse_id={house}"), "*", None).await;
        let mut codes: Vec<&str> = page["data"].as_array().unwrap().iter().map(|one| one["code"].as_str().unwrap()).collect();
        codes.sort_unstable();
        assert_eq!(codes, ["A1", "TONG"]);
        let home = ok(&app, "north", "POST", "/transfers", Some(moving(&house, &top))).await;
        refused(&app, "north", "POST", &format!("/transfers/{}/receive", id(&home)), Some(json!({})), (403, "org_out_of_scope")).await;
        ok(&app, "ada", "POST", &format!("/transfers/{}/receive", id(&home)), Some(json!({}))).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hàng của nhánh kia, hàng nháp của nút trên: người ở nhánh này không nhập kho được, và không dò được là có.
#[tokio::test]
async fn bien_the_ngoai_tam_nhin() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let theirs = goods_at(&app, "CUA-B", Some(tree.b), json!({})).await;
        let draft = json!({"kind": "physical", "translations": [{"locale": "vi", "name": "Nháp"}], "variants": [{"sku": "NHAP"}]});
        let (_, draft) = call(&app, "ada", "POST", "/catalog/products", "*", Some(draft)).await;
        let draft = id(&draft["data"]["variants"][0]);
        let house = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let code = (404, "inventory.variant_not_found");
        for variant in [&theirs, &draft] {
            refused(&app, "north", "POST", "/movements", Some(receipt(&house, variant, 1)), code).await;
            let uri = format!("/warehouses/{house}/stock/{variant}/settings");
            refused(&app, "north", "PUT", &uri, Some(json!({})), code).await;
            let count = id(&ok(&app, "north", "POST", "/counts", Some(json!({"warehouse_id": house}))).await);
            let lines = json!({"lines": [{"variant_id": variant, "counted": 1}]});
            refused(&app, "north", "PUT", &format!("/counts/{count}/lines"), Some(lines), code).await;
        }
        // Người ở nút gốc thì nhập hàng nháp vào kho A được; hàng của B thì không ai đưa vào kho A được.
        ok(&app, "ada", "POST", "/movements", Some(receipt(&house, &draft, 1))).await;
        refused(&app, "ada", "POST", "/movements", Some(receipt(&house, &theirs, 1)), code).await;
        let there = warehouse(&app, "B", json!({"org_id": tree.b.as_uuid()})).await;
        post(&app, receipt(&there, &theirs, 2)).await;
        let moving = json!({"from_warehouse_id": there, "to_warehouse_id": house, "lines": [{"variant_id": theirs, "quantity": 1}]});
        refused(&app, "ada", "POST", "/transfers", Some(moving), code).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_nay_khong_thay_gi_cua_khach_kia() {
    TestDatabase::run(async |test| {
        let all = everything();
        let app = builder(test)
            .tenant("beta")
            .tenant_dedicated("gamma")
            .user_in("beta", "bea", 0xbea, &all)
            .user_in("gamma", "cee", 0xcee, &all)
            .build()
            .await
            .unwrap();
        let house = warehouse(&app, MARKER, json!({"name": MARKER})).await;
        warehouse(&app, "HAI", json!({"name": MARKER})).await;
        let milk = milk(&app, MARKER).await;
        for lot in [MARKER, "BI-MAT-NHANH-A-2"] {
            let mut body = lot_receipt(&house, &milk, 5, lot, "2099-01-01");
            body["reference"] = json!(MARKER);
            post(&app, body).await;
        }
        let held = json!({"key": MARKER, "lines": [{"variant_id": milk, "quantity": 1}]});
        let held = ok(&app, "ada", "POST", "/holds", Some(held)).await;
        let count = ok(
            &app,
            "ada",
            "POST",
            "/counts",
            Some(json!({"warehouse_id": house, "note": MARKER})),
        )
        .await;
        for who in ["bea", "cee"] {
            for value in [&json!({"id": house}), &held, &count] {
                let own = id(value);
                let ids = [("id", own.clone()), ("variant_id", milk.clone())];
                assert_eq!(
                    leak_check(&app, who, MARKER, &ids).await.unwrap(),
                    Vec::<String>::new()
                );
            }
            for (method, uri, body, code) in [
                (
                    "POST",
                    "/movements".to_owned(),
                    Some(receipt(&house, &milk, 1)),
                    "inventory.warehouse_not_found",
                ),
                ("DELETE", format!("/warehouses/{house}"), None, "inventory.warehouse_not_found"),
                ("POST", format!("/holds/{}/commit", id(&held)), None, "inventory.hold_not_found"),
                (
                    "POST",
                    format!("/counts/{}/cancel", id(&count)),
                    None,
                    "inventory.count_not_found",
                ),
            ] {
                refused(&app, who, method, &uri, body, (404, code)).await;
            }
        }
        let ids = [("id", house.clone())];
        let (leaks, tried) = cursor_leak_check(&app, "ada", "bea", MARKER, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        assert!(tried >= 3, "{tried}");
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hai nơi độc lập chọn trùng khoá: mỗi nơi một lần giữ, không bên nào thấy hay đụng của bên kia.
#[tokio::test]
async fn khoa_rieng_tung_noi() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let tenant = app.default_tenant();
        let pan = goods_at(&app, "CHAO", None, json!({})).await;
        let mut held = Vec::new();
        for (who, code, unit) in [("north", "A", tree.a), ("south", "B", tree.b)] {
            let house = warehouse(&app, code, json!({"org_id": unit.as_uuid()})).await;
            post(&app, receipt(&house, &pan, 9)).await;
            let body = |quantity: i64| Some(json!({"key": "pos-1", "org_id": unit.as_uuid(), "lines": [{"variant_id": pan, "quantity": quantity}]}));
            let quantity = if held.is_empty() { 1 } else { 2 };
            let made = ok(&app, who, "POST", "/holds", body(quantity)).await;
            assert_eq!((&made["module"], &made["key"]), (&json!("api"), &json!("pos-1")));
            // Trong một nút: gọi lại là chính nó, khác hàng là lỗi.
            assert_eq!(ok(&app, who, "POST", "/holds", body(quantity)).await, made);
            refused(&app, who, "POST", "/holds", body(5), (409, "inventory.hold_key_reused")).await;
            assert_eq!(numbers(&app, &house, &pan).await, (9, quantity, 9 - quantity));
            held.push(id(&made));
        }
        assert_ne!(held[0], held[1]);
        for (who, own, other) in [("north", 0, 1), ("south", 1, 0)] {
            let page = ok(&app, who, "GET", "/holds?key=pos-1", None).await;
            assert_eq!((page.as_array().unwrap().len(), id(&page[0])), (1, held[own].clone()));
            let theirs = format!("/holds/{}/release", held[other]);
            refused(&app, who, "POST", &theirs, None, (404, "inventory.hold_not_found")).await;
        }
        // Module khác cùng khoá: cũng là lần giữ riêng; và không module nào xưng là REST được.
        let lines = [of(&pan, 1)];
        for module in ["orders", "carts"] {
            let key = HoldKey::new(module, "pos-1");
            assert_eq!(orders(&app).find_hold(&tenant, key).await.unwrap(), None);
            let request = HoldRequest::new(key, tree.a, &lines);
            assert!(matches!(orders(&app).hold(&tenant, Actor::system(), request).await.unwrap(), Held::Held(_)));
        }
        let api = HoldKey::new("api", "pos-1");
        assert!(orders(&app).find_hold(&tenant, api).await.is_err());
        assert!(orders(&app).release(&tenant, Actor::system(), api).await.is_err());
        let row = ok(&app, "north", "GET", "/ledger?reference=orders:pos-1", None).await;
        assert_eq!(row.as_array().unwrap().len(), 1);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Huỷ phiếu nhận dở hay kèm `despite_correction` cần quyền điều chỉnh ở kho ĐI: có quyền đó ở kho đến, hay ở nút trên mà không gồm nút dưới, thì không tính.
#[tokio::test]
async fn huy_can_quyen_o_kho_di() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let write = ("inventory.write", Scope::Subtree);
        let app = builder(test)
            .member("tren", 0x1, tree.a, &[write, ("inventory.adjust", Scope::Unit)])
            .member("duoi", 0x2, tree.a1, &[write, ("inventory.adjust", Scope::Subtree)])
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let top = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let below = warehouse(&app, "A1", json!({"org_id": tree.a1.as_uuid()})).await;
        let pan = goods(&app, "CHAO").await;
        let sure = || Some(json!({"despite_correction": true}));
        for (from, to, may) in [(&below, &top, "duoi"), (&top, &below, "tren")] {
            post(&app, receipt(from, &pan, 9)).await;
            let body = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 2}]});
            let whole = ok(&app, "ada", "POST", "/transfers", Some(body.clone())).await;
            let part = ok(&app, "ada", "POST", "/transfers", Some(body)).await;
            let one = json!({"lines": [{"line_id": part["lines"][0]["id"], "received": 1}]});
            part_came(&app, "ada", &id(&part), one).await;
            for (sent, body) in [(&whole, sure()), (&part, None)] {
                let uri = format!("/inventory/transfers/{}/cancel", id(sent));
                let other = if may == "duoi" { "tren" } else { "duoi" };
                let (status, answer) = call(&app, other, "POST", &uri, "*", body.clone()).await;
                assert!([403, 404].contains(&status.as_u16()), "{other}: {status} {answer}");
                let (status, answer) = call(&app, may, "POST", &uri, "*", body).await;
                assert_eq!(status, StatusCode::OK, "{may}: {answer}");
            }
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}
