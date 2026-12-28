//! Ranh giới: ai thấy, ai đổi được gì. ID thật của nhánh khác trả lời y như ID bịa, nút bị khoá không ghi được gì, AI agent không vòng qua bước duyệt, giá vốn theo nút của kho.

use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_kernel::privacy::PersonalData as _;
use autoxide_testkit::tool;

use super::*;
use crate::people::People;

const SECRET: i64 = 7_310_459;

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

/// Người chỉ có `inventory.costs.read` ở nhánh A không đọc được giá vốn của kho nút trên và của kho nhánh B.
#[tokio::test]
async fn gia_von_theo_nut_cua_kho() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let grants: Vec<(&str, Scope)> =
            ["inventory.read", "inventory.costs.read"].map(|name| (name, Scope::Subtree)).to_vec();
        let app = builder(test).member("north", 0x1, tree.a, &grants).build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let pan = goods(&app, "CHAO").await;
        let top = warehouse(&app, "TONG", json!({})).await;
        let b =
            warehouse(&app, "B", json!({"org_id": tree.b.as_uuid(), "serves": "everyone"})).await;
        post(&app, priced(&top, &pan, 3, SECRET)).await;
        post(&app, priced(&b, &pan, 4, SECRET + 1)).await;
        let mut leaks = Vec::new();
        for (name, house) in [("nút trên", &top), ("nhánh B", &b)] {
            refused(
                &app,
                "north",
                "GET",
                &format!("/warehouses/{house}/stock/{pan}"),
                None,
                (404, "inventory.warehouse_not_found"),
            )
            .await;
            let uri = format!(
                "/unit-costs?variant_ids={pan}&org_id={}&warehouse_id={house}",
                tree.a.as_uuid()
            );
            let (status, answer) = raw(&app, "north", "GET", &uri, None).await;
            if answer.to_string().contains(":73104") {
                leaks.push(format!("{name}: {status} {answer}"));
            }
        }
        assert!(leaks.is_empty(), "LỘ GIÁ VỐN: {leaks:#?}");
    })
    .await
    .unwrap();
}

/// Người chỉ có `inventory.count` tự mở một phiếu KHÔNG mù cho cùng kho thì cũng không thấy số sổ.
#[tokio::test]
async fn dem_mu_khong_mo_phieu_khac_de_xem() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("dem", 0xde, &["inventory.count"]).build().await.unwrap();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 7319)).await;
        let blind =
            ok(&app, "ada", "POST", "/counts", Some(json!({"warehouse_id": house, "blind": true})))
                .await;
        let sheet = listed(&app, "dem", &format!("/counts/{}/sheet", id(&blind))).await;
        assert_eq!(sheet[0]["on_hand"], Value::Null);
        let (status, own) = raw(
            &app,
            "dem",
            "POST",
            "/counts",
            Some(json!({"warehouse_id": house, "blind": false})),
        )
        .await;
        assert_eq!(status, 201, "{own}");
        let sheet = listed(&app, "dem", &format!("/counts/{}/sheet", id(&own["data"]))).await;
        assert_ne!(sheet[0]["on_hand"], 7319, "người đếm mù thấy số sổ: {sheet:?}");
    })
    .await
    .unwrap();
}

/// AI agent không xoá, không tạo tồn mà không qua người duyệt.
#[tokio::test]
async fn agent_khong_vong_buoc_duyet() {
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(0xa9), ["inventory.read", "inventory.write", "catalog.read"].map(str::to_owned))
            .with_actor_kind(ActorKind::Agent);
        let app = builder(test).principal("agent", agent).build().await.unwrap();
        let (house, to) = (warehouse(&app, "K1", json!({})).await, warehouse(&app, "K2", json!({})).await);
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&house, &pan, 50)).await;
        let mut passed = Vec::new();
        for (kind, reason) in [("issue", "loss"), ("issue", "correction"), ("issue", "found"), ("receipt", "found"), ("receipt", "correction"), ("receipt", "loss")] {
            let body = json!({"warehouse_id": house, "kind": kind, "reason": reason, "lines": [{"variant_id": pan, "quantity": 5}]});
            let (status, answer) = raw(&app, "agent", "POST", "/movements", Some(body)).await;
            if status != 403 {
                passed.push(format!("{kind}/{reason}: {status} {}", answer["code"]));
            }
        }
        let body = json!({"from_warehouse_id": house, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 1}]});
        let sent = ok(&app, "ada", "POST", "/transfers", Some(body)).await;
        let much = json!({"accept_extra": true, "lines": [{"line_id": sent["lines"][0]["id"], "received": 1_000}]});
        let (status, _) = raw(&app, "agent", "POST", &format!("/transfers/{}/receive", id(&sent)), Some(much)).await;
        if status != 403 {
            passed.push(format!("transfer accept_extra 1 -> 1000: {status}, tồn {:?}", numbers(&app, &to, &pan).await));
        }
        assert!(passed.is_empty(), "AGENT ĐỔI TỒN KHÔNG AI DUYỆT: {passed:#?}");
    })
    .await
    .unwrap();
}

/// Người đặt hàng không được xem giá đổi ngày hẹn: đơn giá đã thoả thuận còn nguyên.
#[tokio::test]
async fn sua_don_mua_giu_gia_khong_thay() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("mua", 0x30a, &["inventory.read", "inventory.purchase", "catalog.read"]).build().await.unwrap();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        let order = json!({"warehouse_id": house, "lines": [{"variant_id": pan, "quantity": 5, "unit_cost_minor": 9_000}]});
        let order = id(&ok(&app, "ada", "POST", "/purchases", Some(order)).await);
        // Đọc rồi gửi lại y nguyên, chỉ đổi ngày hẹn.
        let seen = ok(&app, "mua", "GET", &format!("/purchases/{order}"), None).await;
        let line = &seen["lines"][0];
        assert_eq!(line["unit_cost_minor"], Value::Null);
        let body = json!({"expected_on": "2099-01-01", "lines": [{"variant_id": line["variant_id"], "quantity": line["quantity"], "unit_cost_minor": line["unit_cost_minor"]}]});
        let (status, answer) = raw(&app, "mua", "PUT", &format!("/purchases/{order}"), Some(body)).await;
        let after = ok(&app, "ada", "GET", &format!("/purchases/{order}"), None).await;
        let (_, come) = receive_order(&app, "ada", &order, json!({"quantity": 5})).await;
        let cost = stock(&app, &house, &pan).await["cost"].take();
        assert!(status >= 400 || after["lines"][0]["unit_cost_minor"] == 9_000,
            "PUT {status} {answer}; ada thấy đơn giá {}; nhận hàng: {}; giá vốn lô {cost}", after["lines"][0]["unit_cost_minor"], come["data"]["status"]);
    })
    .await
    .unwrap();
}

/// Người của kho nhánh B gọi chọn sê-ri với danh sách rỗng: câu trả lời không mang phần hàng ở kho nhánh A mà `GET` giấu.
#[tokio::test]
async fn chon_se_ri_khong_lo_kho_khac() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let grants: Vec<(&str, Scope)> = ["inventory.read", "inventory.write"].map(|name| (name, Scope::Subtree)).to_vec();
        let app = builder(test).member("south", 0x2, tree.b, &grants).build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let pan = goods(&app, "CHAO").await;
        let a = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid(), "priority": 1})).await;
        let b = warehouse(&app, "B", json!({"org_id": tree.b.as_uuid(), "serves": "everyone", "priority": 2})).await;
        for house in [&a, &b] {
            post(&app, receipt(house, &pan, 3)).await;
        }
        let held = json!({"key": "BI-MAT-A", "org_id": tree.a.as_uuid(), "lines": [{"variant_id": pan, "quantity": 5}]});
        let held = id(&ok(&app, "ada", "POST", "/holds", Some(held)).await);
        refused(&app, "south", "GET", &format!("/holds/{held}"), None, (404, "inventory.hold_not_found")).await;
        let (status, answer) = raw(&app, "south", "PUT", &format!("/holds/{held}/serials"), Some(json!({"warehouse_id": b, "lines": []}))).await;
        assert!(!answer.to_string().contains(&a), "LỘ KHO A: {status} {answer}");
    })
    .await
    .unwrap();
}

/// Người nhận chuyến đầu của phiếu chuyển, người giao hộ lần giữ của người khác: có trong bản xuất dữ liệu cá nhân.
#[tokio::test]
async fn xuat_du_lieu_nguoi_nhan_chuyen_dau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (from, to) = (warehouse(&app, "K1", json!({})).await, warehouse(&app, "K2", json!({})).await);
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&from, &pan, 20)).await;
        let body = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 5}]});
        let sent = ok(&app, "ada", "POST", "/transfers", Some(body)).await;
        let receive = format!("/transfers/{}/receive", id(&sent));
        let some = json!({"lines": [{"line_id": sent["lines"][0]["id"], "received": 2}]});
        part_came(&app, "kim", &id(&sent), some).await;
        ok(&app, "ada", "POST", &receive, Some(json!({}))).await;
        let held = json!({"key": "h", "org_id": root(&app).as_uuid(), "lines": [{"variant_id": pan, "quantity": 1}]});
        let held = id(&ok(&app, "ada", "POST", "/holds", Some(held)).await);
        ok(&app, "kim", "POST", &format!("/holds/{held}/commit"), None).await;
        let tenant = app.default_tenant();
        let kim = Uuid::from_u128(0x41);
        let kept = tenant.db().read_latest().find::<Entry>().filter(Entry::CREATED_BY.eq(Some(kim))).count().await.unwrap();
        let told = People.export(&tenant, kim).await.unwrap();
        let empty = told.as_object().unwrap().values().all(|part| part == &json!([]));
        assert!(kept == 0 || !empty, "sổ có {kept} dòng mang ID của kim mà bản xuất rỗng: {told}");
    })
    .await
    .unwrap();
}

/// Người nhánh B gọi mọi endpoint mới với ID thật của nhánh A và với ID bịa: câu trả lời phải y như nhau.
#[tokio::test]
async fn khong_do_duoc_id_that() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let all: Vec<(&str, Scope)> = ALL.iter().chain(&["catalog.read"]).map(|name| (*name, Scope::Subtree)).collect();
        let app = builder(test).member("south", 0x2, tree.b, &all)
            .member("dem", 0x4, tree.b, &[("inventory.count", Scope::Subtree)])
            .member("mua", 0x5, tree.b, &[("inventory.purchase", Scope::Subtree)])
            .build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let pan = goods(&app, "CHAO").await;
        let a = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let b = warehouse(&app, "B", json!({"org_id": tree.b.as_uuid()})).await;
        post(&app, priced(&a, &pan, 20, SECRET)).await;
        post(&app, receipt(&b, &pan, 5)).await;
        let supplier = id(&ok(&app, "ada", "POST", "/suppliers", Some(json!({"code": "NCCA", "name": "MARKER", "org_id": tree.a.as_uuid()}))).await);
        let order = json!({"warehouse_id": a, "supplier_id": supplier, "reference": "PO-A", "lines": [{"variant_id": pan, "quantity": 3}]});
        let order = ok(&app, "ada", "POST", "/purchases", Some(order)).await;
        let a2 = warehouse(&app, "A2", json!({"org_id": tree.a1.as_uuid()})).await;
        let sent = json!({"from_warehouse_id": a, "to_warehouse_id": a2, "reference": "CK-A", "lines": [{"variant_id": pan, "quantity": 2}]});
        let sent = ok(&app, "ada", "POST", "/transfers", Some(sent)).await;
        let held = json!({"key": "h", "org_id": tree.a.as_uuid(), "lines": [{"variant_id": pan, "quantity": 2}]});
        let held = id(&ok(&app, "ada", "POST", "/holds", Some(held)).await);
        ok(&app, "ada", "POST", "/serials", Some(json!({"warehouse_id": a, "variant_id": pan, "serials": ["SN-A"]}))).await;
        let serial = id(&listed(&app, "ada", "/serials").await[0]);
        let count = id(&ok(&app, "ada", "POST", "/counts", Some(json!({"warehouse_id": a, "blind": true}))).await);
        let fake = Uuid::now_v7().to_string();
        let line = json!([{"variant_id": pan, "quantity": 1}]);
        let put = json!({"code": "Z", "name": "z", "active": true});
        let cases: Vec<(&str, &str, &str, Option<Value>)> = vec![
            ("GET", "/suppliers/{}", &supplier, None),
            ("PUT", "/suppliers/{}", &supplier, Some(put)),
            ("GET", "/purchases/{}", "ORDER", None),
            ("PUT", "/purchases/{}", "ORDER", Some(json!({"lines": line}))),
            ("POST", "/purchases/{}/close", "ORDER", None),
            ("POST", "/transfers/{}/settle", "SENT", Some(json!({}))),
            ("POST", "/transfers/{}/receive", "SENT", Some(json!({}))),
            ("GET", "/transfers/{}", "SENT", None),
            ("PUT", "/holds/{}/serials", &held, Some(json!({"warehouse_id": b, "lines": []}))),
            ("PUT", "/holds/{}/serials", &held, Some(json!({"warehouse_id": a, "lines": []}))),
            ("POST", "/holds/{}/commit-part", &held, Some(json!({"key": "p", "lines": line}))),
            ("PUT", "/holds/{}/lines", &held, Some(json!({"lines": line}))),
            ("POST", "/holds/{}/free-key", &held, None),
            ("GET", "/serials/{}/moves", &serial, None),
            ("GET", "/counts/{}/sheet", &count, None),
            ("GET", "/counts/{}/lines", &count, None),
            ("GET", "/counts/{}", &count, None),
            ("GET", "/suppliers?warehouse_id={}", &a, None),
            ("GET", "/serials?warehouse_id={}", &a, None),
            ("GET", "/purchases?warehouse_id={}", &a, None),
            ("GET", "/purchases?supplier_id={}", &supplier, None),
            ("GET", "/reorder?warehouse_id={}", &a, None),
        ];
        let (order_id, sent_id) = (id(&order), id(&sent));
        let mut differ = Vec::new();
        let plain = |answer: &Value, one: &str| answer.to_string().replace(one, "ID");
        for who in ["south", "dem", "mua"] {
            for (method, uri, real, body) in &cases {
                let real = match *real { "ORDER" => order_id.as_str(), "SENT" => sent_id.as_str(), other => other };
                let one = raw(&app, who, method, &uri.replace("{}", real), body.clone()).await;
                let two = raw(&app, who, method, &uri.replace("{}", &fake), body.clone()).await;
                let strip = |mut answer: Value| { if let Some(map) = answer.as_object_mut() { map.remove("request_id"); map.remove("instance"); map.remove("trace_id"); } answer };
                let (first, second) = (plain(&strip(one.1.clone()), real), plain(&strip(two.1.clone()), &fake));
                if one.0 != two.0 || one.1["code"] != two.1["code"] || (one.0 < 300 && first != second) {
                    differ.push(format!("{who} {method} {uri}: thật {} {} / bịa {} {}", one.0, one.1, two.0, two.1));
                }
            }
            for (uri, field, real, body) in [
                ("/movements", "warehouse_id", &a, json!({"kind": "receipt", "reason": "purchase", "lines": line})),
                ("/costs", "warehouse_id", &a, json!({"currency": "VND", "lines": [{"variant_id": pan, "unit_cost_minor": 1}]})),
                ("/serials", "warehouse_id", &a, json!({"variant_id": pan, "serials": ["Q"]})),
                ("/serials/remove", "warehouse_id", &a, json!({"variant_id": pan, "serials": ["SN-A"]})),
                ("/purchases", "warehouse_id", &a, json!({"lines": line})),
                ("/purchases", "supplier_id", &supplier, json!({"warehouse_id": b, "lines": line})),
                ("/transfers", "to_warehouse_id", &a, json!({"from_warehouse_id": b, "lines": line})),
                ("/counts", "warehouse_id", &a, json!({"blind": true})),
            ] {
                let mut answers = Vec::new();
                for one in [real.as_str(), fake.as_str()] {
                    let mut body = body.clone();
                    body[field] = json!(one);
                    let (status, answer) = raw(&app, who, "POST", uri, Some(body)).await;
                    answers.push((status, answer["code"].clone()));
                }
                if answers[0] != answers[1] {
                    differ.push(format!("{who} POST {uri} {field}: {answers:?}"));
                }
            }
        }
        // Tìm kiếm chung, số liệu.
        for q in ["NCCA", "MARKER", "PO-A", "CK-A", "SN-A"] {
            let (_, body) = call(&app, "south", "GET", &format!("/kernel/find?limit=20&q={q}"), "*", None).await;
            if body["data"]["groups"].to_string().contains("inventory.") {
                differ.push(format!("tìm {q}: {body}"));
            }
        }
        assert!(differ.is_empty(), "{differ:#?}");
    })
    .await
    .unwrap();
}

/// Người thủ kho (chỉ `inventory.write`) và người gọi qua MCP không ghi "mất hàng" bằng phiếu xuất được.
#[tokio::test]
async fn khong_ghi_mat_hang_qua_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 50)).await;
        let client = app.mcp("kim").await.unwrap();
        let body = json!({"warehouse_id": house, "kind": "issue", "reason": "loss", "lines": [{"variant_id": pan, "quantity": 49}]});
        let answer = client.call_tool(autoxide_testkit::tool("inventory.post_movement", body)).await.unwrap();
        client.cancel().await.unwrap();
        assert_eq!(answer.is_error, Some(true), "MCP ghi mất 49 cái, không ai duyệt; còn {:?}", numbers(&app, &house, &pan).await);
    })
    .await
    .unwrap();
}

/// Nút bị khoá: mọi lệnh ghi mới đều `org_frozen`.
#[tokio::test]
async fn nut_bi_khoa_khong_ghi_gi() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let app = builder(test).build().await.unwrap();
        let tenant = app.default_tenant();
        let tree = tree.plant(&tenant).await;
        let pan = goods(&app, "CHAO").await;
        let a = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let top = warehouse(&app, "TONG", json!({})).await;
        for house in [&a, &top] { post(&app, priced(house, &pan, 20, 5)).await; }
        let supplier = id(&ok(&app, "ada", "POST", "/suppliers", Some(json!({"code": "N", "name": "n", "org_id": tree.a.as_uuid()}))).await);
        let line = json!([{"variant_id": pan, "quantity": 1}]);
        let order = id(&ok(&app, "ada", "POST", "/purchases", Some(json!({"warehouse_id": a, "lines": line}))).await);
        let send = async |from: &str, to: &str| ok(&app, "ada", "POST", "/transfers", Some(json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": line}))).await;
        let (up, down) = (id(&send(&a, &top).await), id(&send(&top, &a).await));
        let odd = send(&a, &top).await;
        ok(&app, "ada", "POST", &format!("/transfers/{}/receive", id(&odd)), Some(json!({"lines": [{"line_id": odd["lines"][0]["id"], "received": 0}]}))).await;
        let held = id(&ok(&app, "ada", "POST", "/holds", Some(json!({"key": "h", "org_id": tree.a.as_uuid(), "lines": [{"variant_id": pan, "quantity": 2}]}))).await);
        let count = id(&ok(&app, "ada", "POST", "/counts", Some(json!({"warehouse_id": a}))).await);
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, tenant.id(), tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        let mut odd_ones = Vec::new();
        for (method, uri, body) in [
            ("POST", "/movements".to_owned(), Some(receipt(&a, &pan, 1))),
            ("POST", "/costs".to_owned(), Some(json!({"warehouse_id": a, "currency": "VND", "lines": [{"variant_id": pan, "unit_cost_minor": 1}]}))),
            ("POST", "/serials".to_owned(), Some(json!({"warehouse_id": a, "variant_id": pan, "serials": ["Q"]}))),
            ("POST", "/serials/remove".to_owned(), Some(json!({"warehouse_id": a, "variant_id": pan, "serials": ["Q"]}))),
            ("PUT", format!("/suppliers/{supplier}"), Some(json!({"code": "N", "name": "m", "active": true}))),
            ("POST", "/suppliers".to_owned(), Some(json!({"code": "M", "name": "m", "org_id": tree.a.as_uuid()}))),
            ("POST", "/purchases".to_owned(), Some(json!({"warehouse_id": a, "lines": line}))),
            ("PUT", format!("/purchases/{order}"), Some(json!({"lines": line}))),
            ("POST", format!("/purchases/{order}/close"), None),
            ("POST", format!("/transfers/{up}/cancel"), None),
            ("POST", format!("/transfers/{down}/receive"), Some(json!({}))),
            ("POST", format!("/transfers/{}/settle", id(&odd)), Some(json!({}))),
            ("POST", "/counts".to_owned(), Some(json!({"warehouse_id": a}))),
            ("PUT", format!("/counts/{count}/lines"), Some(json!({"lines": [{"variant_id": pan, "counted": 1}]}))),
            // Trừ hàng đã giữ, và chọn chiếc cho nó, ở nút khoá là cố ý (DECISIONS); giữ THÊM thì `POST /holds` cấm.
            ("POST", "/holds".to_owned(), Some(json!({"key": "h2", "org_id": tree.a.as_uuid(), "lines": line}))),
            ("PUT", format!("/holds/{held}/lines"), Some(json!({"lines": [{"variant_id": pan, "quantity": 9}]}))),
        ] {
            let (status, answer) = raw(&app, "ada", method, &uri, body).await;
            if answer["code"] != "org_frozen" { odd_ones.push(format!("{method} {uri}: {status} {}", answer["code"])); }
        }
        let (status, answer) = receive_order(&app, "ada", &order, json!({})).await;
        if answer["code"] != "org_frozen" { odd_ones.push(format!("receive purchase: {status} {}", answer["code"])); }
        audit(&app).await;
        assert!(odd_ones.is_empty(), "NÚT KHOÁ MÀ QUA: {odd_ones:#?}");
    })
    .await
    .unwrap();
}

/// Người chỉ có `inventory.count` đọc danh sách của một phiếu ĐÃ chốt trong lúc đang đếm mù phiếu khác.
#[tokio::test]
async fn dem_mu_khong_nhin_qua_phieu_cu() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("dem", 0xde, &["inventory.count"]).build().await.unwrap();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 10)).await;
        let old =
            id(&ok(&app, "ada", "POST", "/counts", Some(json!({"warehouse_id": house}))).await);
        ok(
            &app,
            "ada",
            "PUT",
            &format!("/counts/{old}/lines"),
            Some(json!({"lines": [{"variant_id": pan, "counted": 10}]})),
        )
        .await;
        ok(&app, "ada", "POST", &format!("/counts/{old}/post"), Some(json!({}))).await;
        // Tháng sau: hàng về thêm, đếm mù.
        post(&app, receipt(&house, &pan, 7309)).await;
        let blind = id(&ok(
            &app,
            "ada",
            "POST",
            "/counts",
            Some(json!({"warehouse_id": house, "blind": true})),
        )
        .await);
        assert_eq!(
            listed(&app, "dem", &format!("/counts/{blind}/sheet")).await[0]["on_hand"],
            Value::Null
        );
        let sheet = listed(&app, "dem", &format!("/counts/{old}/sheet")).await;
        assert_eq!(sheet[0]["on_hand"], Value::Null, "{sheet:?}");
        // Số của chính lần kiểm đã chốt thì xem được.
        assert_eq!(listed(&app, "dem", &format!("/counts/{old}/lines")).await[0]["expected"], 10);
    })
    .await
    .unwrap();
}

/// Nút bị khoá mà hàng đã giữ có ghi đủ số sê-ri: DECISIONS nói trừ hàng đã giữ vẫn được.
#[tokio::test]
async fn nut_bi_khoa_van_giao_hang_da_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let pan = goods(&app, "MAY").await;
        let a = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        post(&app, with_serials(receipt(&a, &pan, 2), &["S1", "S2"])).await;
        let held = json!({"key": "h", "org_id": tree.a.as_uuid(), "lines": [{"variant_id": pan, "quantity": 1}]});
        let held = id(&ok(&app, "ada", "POST", "/holds", Some(held)).await);
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, tenant.id(), tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        let first = raw(&app, "ada", "POST", &format!("/holds/{held}/commit"), None).await;
        let pick = json!({"warehouse_id": a, "lines": [{"variant_id": pan, "serials": ["S1"]}]});
        let pick = raw(&app, "ada", "PUT", &format!("/holds/{held}/serials"), Some(pick)).await;
        let then = raw(&app, "ada", "POST", &format!("/holds/{held}/commit"), None).await;
        assert_eq!(then.0, 200, "giao: {} / chọn chiếc: {} / giao lại: {}", first.1["code"], pick.1["code"], then.1["code"]);
    })
    .await
    .unwrap();
}

/// Người mua hàng không xem được giá đổi thứ tiền của đơn, để trống đơn giá: 45.000 đồng thành 45.000 xu.
#[tokio::test]
async fn doi_tien_khi_khong_thay_gia() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("mua", 0x30a, &["inventory.read", "inventory.purchase", "catalog.read"]).build().await.unwrap();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        let order = json!({"warehouse_id": house, "currency": "VND", "lines": [{"variant_id": pan, "quantity": 5, "unit_cost_minor": 45_000}]});
        let order = id(&ok(&app, "ada", "POST", "/purchases", Some(order)).await);
        let body = json!({"currency": "USD", "lines": [{"variant_id": pan, "quantity": 5}]});
        let (status, answer) = raw(&app, "mua", "PUT", &format!("/purchases/{order}"), Some(body)).await;
        assert_eq!((status, problems(&answer)), (422, vec!["currency:hidden_costs".to_owned()]));
        let after = ok(&app, "ada", "GET", &format!("/purchases/{order}"), None).await;
        assert_eq!((&after["currency"], &after["lines"][0]["unit_cost_minor"]), (&json!("VND"), &json!(45_000)));
    })
    .await
    .unwrap();
}

/// Biến thể của nhánh B: hàng thật và dịch vụ thì người nhánh A nhận câu trả lời như ID bịa.
#[tokio::test]
async fn loai_hang_cua_nhanh_khac_khong_lo() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let all: Vec<(&str, Scope)> = ALL.iter().chain(&["catalog.read"]).map(|name| (*name, Scope::Subtree)).collect();
        let app = builder(test).member("north", 0x1, tree.a, &all).build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let house = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let hidden = warehouse(&app, "B", json!({"org_id": tree.b.as_uuid()})).await;
        let body = json!({"kind": "service", "org_id": tree.b.as_uuid(), "translations": [{"locale": "vi", "name": "Dịch vụ mật"}],
            "variants": [{"sku": "DV-B", "price": {"amount_minor": 1000}}]});
        let (status, made) = call(&app, "ada", "POST", "/catalog/products", "*", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let service = id(&made["data"]["variants"][0]);
        let theirs = goods_at(&app, "HANG-B", Some(tree.b), json!({})).await;
        let fake = Uuid::now_v7().to_string();
        let mut answers = Vec::new();
        for variant in [&service, &theirs, &fake] {
            for house in [&house, &hidden] {
                let (status, answer) = raw(&app, "north", "POST", "/movements", Some(receipt(house, variant, 1))).await;
                answers.push((status, answer["code"].as_str().unwrap().to_owned()));
            }
        }
        assert!(answers[0..2] == answers[4..6] && answers[2..4] == answers[4..6], "dịch vụ B, hàng B, ID bịa (kho mình, kho giấu): {answers:#?}");
    })
    .await
    .unwrap();
}

/// AI agent nhập hàng, nhận đơn mua được, nhưng không tự nêu tiền và không nhận quá số đặt: mỗi thứ đó đổi giá vốn của cả lô.
#[tokio::test]
async fn agent_khong_tu_neu_gia() {
    TestDatabase::run(async |test| {
        let agent = ["inventory.read", "inventory.write", "catalog.read"].map(str::to_owned);
        let agent = Principal::new(Uuid::from_u128(0xa9), agent).with_actor_kind(ActorKind::Agent);
        let app = builder(test).principal("agent", agent).build().await.unwrap();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        let person = (403, "inventory.needs_a_person");
        refused(&app, "agent", "POST", "/movements", Some(priced(&house, &pan, 5, 9)), person).await;
        ok(&app, "agent", "POST", "/movements", Some(receipt(&house, &pan, 5))).await;
        let order = json!({"warehouse_id": house, "lines": [{"variant_id": pan, "quantity": 4, "unit_cost_minor": 100}]});
        let order = id(&ok(&app, "ada", "POST", "/purchases", Some(order)).await);
        for more in [json!({"quantity": 9, "accept_more": true}), json!({"extra_cost_minor": 1}), json!({"exchange_rate": "2"})] {
            let (status, answer) = receive_order(&app, "agent", &order, more).await;
            assert_eq!((status, answer["code"].as_str().unwrap()), person);
        }
        assert_eq!(receive_order(&app, "agent", &order, json!({"quantity": 4})).await.0, 200);
        let row = stock(&app, &house, &pan).await;
        assert_eq!((&row["on_hand"], &row["cost"]["amount_minor"]), (&json!(9), &json!(400)));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hỏi hai biến thể một lúc: câu lỗi nêu ID nào nói cho người nhánh A biết ID kia có thật hay không.
#[tokio::test]
async fn hoi_hai_id_khong_do_duoc() {
    TestDatabase::run(async |test| {
        let all: Vec<(&str, Scope)> = ALL.iter().chain(&["catalog.read"]).map(|name| (*name, Scope::Subtree)).collect();
        let tree = Tree::planned();
        let app = builder(test).member("north", 0x1, tree.a, &all).build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let house = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let theirs = goods_at(&app, "HANG-B", Some(tree.b), json!({})).await;
        // ID bịa nhỏ hơn mọi ID thật của phút này, và ID mốc lớn nhất.
        let fake = Uuid::now_v7().to_string();
        let mark = "ffffffff-ffff-7fff-bfff-ffffffffffff";
        let mut leaks = Vec::new();
        let count = id(&ok(&app, "north", "POST", "/counts", Some(json!({"warehouse_id": house}))).await);
        let two = |one: &str| json!([{"variant_id": one, "quantity": 1}, {"variant_id": mark, "quantity": 1}]);
        let mut cases = Vec::new();
        for one in [&theirs, &fake] {
            cases.push(vec![
                ("POST", "/movements".to_owned(), json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": two(one)})),
                ("POST", "/movements".to_owned(), json!({"warehouse_id": house, "kind": "issue", "reason": "internal_use", "lines": two(one)})),
                ("POST", "/purchases".to_owned(), json!({"warehouse_id": house, "lines": two(one)})),
                ("PUT", format!("/counts/{count}/lines"), json!({"lines": [{"variant_id": one, "counted": 1}, {"variant_id": mark, "counted": 1}]})),
            ]);
        }
        for at in 0..cases[0].len() {
            let mut answers = Vec::new();
            for (case, one) in cases.iter().zip([&theirs, &fake]) {
                let (method, uri, body) = &case[at];
                let (status, answer) = raw(&app, "north", method, uri, Some(body.clone())).await;
                answers.push((status, answer["detail"].as_str().unwrap_or_default().replace(one.as_str(), "ID")));
            }
            if answers[0] != answers[1] { leaks.push(format!("{} {}: {answers:?}", cases[0][at].0, cases[0][at].1)); }
        }
        assert!(leaks.is_empty(), "LỘ ID CÓ THẬT: {leaks:#?}");
    })
    .await
    .unwrap();
}

/// Tài khoản dịch vụ gọi qua MCP: "mọi lệnh qua MCP bị từ chối" (DECISIONS).
#[tokio::test]
async fn chuong_trinh_qua_mcp_cung_phai_co_nguoi_duyet() {
    TestDatabase::run(async |test| {
        let service = Principal::new(Uuid::from_u128(0x5e), everything().into_iter().map(str::to_owned)).with_actor_kind(ActorKind::Service);
        let appkind = Principal::new(Uuid::from_u128(0x5f), everything().into_iter().map(str::to_owned)).with_actor_kind(ActorKind::App);
        let app = builder(test).principal("svc", service).principal("plug", appkind).build().await.unwrap();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 50)).await;
        let mut passed = Vec::new();
        for who in ["ada", "svc", "plug"] {
            let client = app.mcp(who).await.unwrap();
            for body in [
                json!({"warehouse_id": house, "kind": "issue", "reason": "loss", "lines": [{"variant_id": pan, "quantity": 9}]}),
                priced(&house, &pan, 1, 1_000_000),
            ] {
                let answer = client.call_tool(tool("inventory.post_movement", body.clone())).await.unwrap();
                if answer.is_error != Some(true) { passed.push(format!("{who}: {} {}", body["kind"], body["reason"])); }
            }
            client.cancel().await.unwrap();
        }
        assert!(passed.is_empty(), "QUA MCP MÀ KHÔNG AI DUYỆT: {passed:?}; tồn {:?}", numbers(&app, &house, &pan).await);
    })
    .await
    .unwrap();
}

/// Giữ tay hay hỏi tồn món của nhánh khác: như ID bịa, kể cả ở kho cho đặt trước.
#[tokio::test]
async fn khong_giu_hang_nhanh_khac() {
    TestDatabase::run(async |test| {
        let all: Vec<(&str, Scope)> = ALL.iter().chain(&["catalog.read"]).map(|name| (*name, Scope::Subtree)).collect();
        let tree = Tree::planned();
        let app = builder(test).member("north", 0x1, tree.a, &all).build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let mut answers = Vec::new();
        let theirs = goods_at(&app, "HANG-B", Some(tree.b), json!({})).await;
        let fake = Uuid::now_v7().to_string();
        for (code, back) in [("A", false), ("A2", true)] {
            warehouse(&app, code, json!({"org_id": tree.a.as_uuid(), "allow_backorder": back})).await;
            for (n, one) in [&theirs, &fake].into_iter().enumerate() {
                let body = json!({"key": format!("k{code}{n}"), "org_id": tree.a.as_uuid(), "lines": [{"variant_id": one, "quantity": 1}]});
                let (status, answer) = call(&app, "north", "POST", "/inventory/holds", "*", Some(body)).await;
                answers.push((code, n, status.as_u16(), answer["code"].clone()));
                let uri = format!("/availability?org_id={}&variant_ids={one}", tree.a.as_uuid());
                assert_eq!(ok(&app, "north", "GET", &uri, None).await, json!([]));
            }
        }
        assert!(answers.iter().all(|one| one.2 == 404), "{answers:#?}");
    }).await.unwrap();
}
