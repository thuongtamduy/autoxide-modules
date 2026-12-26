//! Cách ly: khách thuê này không chạm được đơn của khách thuê kia, nhánh này không chạm được đơn của nhánh kia, người mua không chạm được đơn của người khác. Câu trả lời luôn như
//! thể đơn không tồn tại.

use autoxide_kernel::access::{Principal, Scope};
use autoxide_testkit::{branch_leak_check, cursor_leak_check, leak_check, tool};

use super::*;

/// Dấu của dữ liệu không được lộ: không thể trùng ngẫu nhiên với một UUID.
const SECRET: &str = "BIMATCUAA";

/// Một đơn đủ mọi thứ mang [`SECRET`], do người có quyền `who` nhập ở nút `org`.
struct Seeded {
    order: String,
    part: String,
    back: String,
    method: String,
}

async fn seed(app: &TestApp, who: &str, org: Uuid) -> Seeded {
    let body = json!({"org_id": org, "method": {"name": SECRET, "fee_minor": 5_000}});
    let method = id(&ok(app, who, "POST", "/orders/shipping-methods", Some(body)).await);
    let product = json!({"kind": "service", "org_id": org, "translations": [{"locale": "vi", "name": SECRET}],
        "variants": [{"sku": SECRET, "price": {"amount_minor": 100_000}}]});
    let made = ok(app, who, "POST", "/catalog/products", Some(product)).await;
    ok(app, who, "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
    let mut order = String::new();
    let mut back = String::new();
    let mut part = String::new();
    // Hai đơn, để danh sách có con trỏ trang.
    for key in ["1", "2"] {
        let body = json!({"key": key, "org_id": org, "name": SECRET, "email": "bimatcuaa@example.com", "phone": "0912345678",
            "lines": [{"variant_id": made["variants"][0]["id"], "quantity": 2}], "payment_method": "cod", "note": SECRET, "staff_note": SECRET});
        order = id(&ok(app, who, "POST", "/orders", Some(body)).await);
        let uri = format!("/orders/{order}");
        for step in ["confirm", "ship", "deliver"] {
            ok(app, who, "POST", &format!("{uri}/{step}"), Some(json!({}))).await;
        }
        let seen = ok(app, who, "GET", &uri, None).await;
        part = text(&seen["lines"][0]["parts"][0]["id"]);
        let body = json!({"order_id": order, "key": "1", "reason": "defective", "note": SECRET, "lines": [{"part_id": part, "quantity": 1}]});
        back = id(&ok(app, who, "POST", "/orders/returns", Some(body)).await);
        let pay = json!({"key": "1", "method": "cod", "amount_minor": 1_000, "note": SECRET});
        ok(app, who, "POST", &format!("{uri}/payments"), Some(pay)).await;
    }
    Seeded { order, part, back, method }
}

/// Mọi lệnh trên đơn, trả hàng, cách giao của người khác đều là 404, bằng REST lẫn MCP; danh sách, file, ô tìm kiếm không có dấu nào.
async fn untouchable(app: &TestApp, who: &str, them: &Seeded) {
    let Seeded { order, part, back, method } = them;
    let money = json!({"key": "9", "method": "cod", "amount_minor": 1});
    let reason = json!({"reason": "other"});
    let line = json!([{"part_id": part, "quantity": 1}]);
    let shipping = json!({"method": {"name": "Chiếm", "fee_minor": 0}});
    let on_order = [
        ("GET", "", None),
        ("GET", "/history", None),
        ("PATCH", "", Some(json!({"staff_note": "x"}))),
        ("POST", "/lower-price", Some(json!({"shipping_fee_minor": 0}))),
        ("POST", "/confirm", None),
        ("POST", "/prepare", None),
        ("POST", "/ship", Some(json!({}))),
        ("POST", "/deliver", Some(json!({"delivered_at": "2026-12-20T03:00:00Z"}))),
        ("POST", "/undeliver", Some(json!({"restock": true}))),
        ("POST", "/complete", None),
        ("POST", "/cancel", Some(reason.clone())),
        ("POST", "/extend", Some(json!({"until": "2027-01-10T00:00:00Z"}))),
        ("POST", "/hold-goods", None),
        ("POST", "/payments", Some(money.clone())),
        ("POST", "/refunds", Some(money.clone())),
    ];
    let mut commands: Vec<(&str, String, Option<Value>)> = on_order
        .into_iter()
        .map(|(verb, path, body)| (verb, format!("/orders/{order}{path}"), body))
        .collect();
    let asked = json!({"order_id": order, "key": "9", "reason": "other", "lines": line});
    commands.extend([
        ("POST", "/orders/returns".to_owned(), Some(asked.clone())),
        ("GET", format!("/orders/returns/{back}"), None),
        ("POST", format!("/orders/returns/{back}/approve"), Some(json!({}))),
        ("POST", format!("/orders/returns/{back}/reject"), Some(json!({"answer": "x"}))),
        ("POST", format!("/orders/returns/{back}/receive"), Some(json!({}))),
        ("GET", format!("/orders/shipping-methods/{method}"), None),
        ("PUT", format!("/orders/shipping-methods/{method}"), Some(shipping.clone())),
        ("DELETE", format!("/orders/shipping-methods/{method}"), None),
    ]);
    for (verb, uri, body) in commands {
        let (status, answer) = call(app, who, verb, &uri, body).await;
        assert_eq!(status.as_u16(), 404, "{verb} {uri}: {answer}");
        assert!(!answer.to_string().contains(SECRET), "{answer}");
    }
    for uri in [
        "/orders".to_owned(),
        format!("/orders/returns?order_id={order}"),
        "/orders/shipping-methods".to_owned(),
        "/kernel/find?q=bimatcuaa@example.com".to_owned(),
        "/kernel/find?q=0912345678".to_owned(),
    ] {
        let (status, page) = call(app, who, "GET", &uri, None).await;
        assert!(status.is_success(), "{uri}: {page}");
        assert!(!page.to_string().contains(SECRET), "{uri}: {page}");
    }
    for sheet in ["orders", "lines"] {
        let uri = format!("/api/v1/orders/export/{sheet}");
        let file = app.get(&uri).token(who).send().await.unwrap();
        assert!(file.status_code().is_success(), "{}", file.text());
        assert!(!file.text().contains(SECRET));
    }
    let client = app.mcp(who).await.unwrap();
    for (name, args) in [
        ("get_order", json!({"id": order})),
        ("list_order_history", json!({"id": order})),
        ("update_order", json!({"id": order, "version": "*", "staff_note": "x"})),
        ("lower_order_price", json!({"id": order, "version": "*", "shipping_fee_minor": 0})),
        ("confirm_order", json!({"id": order})),
        ("prepare_order", json!({"id": order})),
        ("ship_order", json!({"id": order})),
        ("deliver_order", json!({"id": order})),
        ("undeliver_order", json!({"id": order, "restock": true})),
        ("complete_order", json!({"id": order})),
        ("cancel_order", json!({"id": order, "reason": "other"})),
        ("extend_order", json!({"id": order, "until": "2027-01-10T00:00:00Z"})),
        ("hold_order_goods", json!({"id": order})),
        ("record_payment", json!({"id": order, "payment": money})),
        ("refund_order", json!({"id": order, "refund": money})),
        ("reverse_payment", json!({"id": order, "payment_id": order, "note": "x"})),
        ("settle_refund", json!({"id": order, "refund_id": order, "outcome": {"refunded": false}})),
        ("create_return", asked),
        ("get_return", json!({"id": back})),
        ("approve_return", json!({"id": back})),
        ("reject_return", json!({"id": back, "answer": "x"})),
        ("receive_return", json!({"id": back})),
        ("get_shipping_method", json!({"id": method})),
        (
            "update_shipping_method",
            json!({"id": method, "version": "*", "method": shipping["method"]}),
        ),
        ("delete_shipping_method", json!({"id": method, "version": "*"})),
    ] {
        let answer = client.call_tool(tool(&format!("orders.{name}"), args)).await.unwrap();
        let shown = serde_json::to_string(&answer).unwrap();
        assert_eq!(answer.is_error, Some(true), "{name}: {shown}");
        assert!(shown.contains("_not_found") && !shown.contains(SECRET), "{name}: {shown}");
    }
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn khach_thue_nay_khong_cham_duoc_don_cua_khach_thue_kia() {
    TestDatabase::run(async |test| {
        let all = everything();
        let app = builder(test)
            .tenant("a")
            .tenant("c")
            .tenant_dedicated("b")
            .user_in("a", "admin-a", 1, &all)
            .user_in("b", "admin-b", 1, &all)
            .user_in("c", "admin-c", 1, &all)
            .build()
            .await
            .unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let of = async |slug: &str| app.tenant(slug).await.unwrap();
        let them = seed(&app, "admin-a", root_of(of("a").await.id()).as_uuid()).await;
        let ids = [("id", them.order.clone()), ("order_id", them.order.clone())];
        for other in ["admin-b", "admin-c"] {
            assert_eq!(leak_check(&app, other, SECRET, &ids).await.unwrap(), Vec::<String>::new());
            let ids = [("id", them.back.clone())];
            assert_eq!(leak_check(&app, other, SECRET, &ids).await.unwrap(), Vec::<String>::new());
            let (leaks, tried) =
                cursor_leak_check(&app, "admin-a", other, SECRET, &ids).await.unwrap();
            assert_eq!((leaks, tried > 0), (Vec::<String>::new(), true));
            untouchable(&app, other, &them).await;
        }
        assert_eq!(audit_tenant(&app, &of("a").await).await, 2);
        // Số đơn đếm riêng cho từng khách thuê.
        let own = seed(&app, "admin-c", root_of(of("c").await.id()).as_uuid()).await;
        let seen = ok(&app, "admin-c", "GET", &format!("/orders/{}", own.order), None).await;
        assert_eq!(seen["number"], "DH261220-0002");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhanh_nay_khong_cham_duoc_don_cua_nhanh_kia() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let all: Vec<(&str, Scope)> =
            everything().into_iter().map(|name| (name, Scope::Subtree)).collect();
        let app = people(builder(test))
            .member("north", 0x10, tree.a, &all)
            .member("south", 0x20, tree.b, &all)
            .build()
            .await
            .unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let tree = tree.plant(&app.default_tenant()).await;
        let (a, b) = (tree.a.as_uuid(), tree.b.as_uuid());
        let them = seed(&app, "north", a).await;
        let ids = [("id", them.order.clone()), ("order_id", them.order.clone()), ("org_id", a.to_string())];
        let leaks = branch_leak_check(&app, "south", SECRET, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        untouchable(&app, "south", &them).await;
        // Bán, đặt cài đặt ở nút ngoài phạm vi: từ chối.
        let uri = format!("/orders/settings/{a}");
        for (method, body) in [("GET", None), ("PUT", Some(json!({"cod": false})))] {
            let (status, answer) = call(&app, "south", method, &uri, body).await;
            assert_eq!(status.as_u16(), 403, "{answer}");
        }
        let body = json!({"key": "x", "org_id": a, "name": "X", "phone": "0912345678", "lines": [{"variant_id": Uuid::now_v7(), "quantity": 1}], "payment_method": "cod"});
        let (status, answer) = call(&app, "south", "POST", "/orders", Some(body)).await;
        assert_eq!((status.as_u16(), &answer["code"]), (403, &json!("org_out_of_scope")));
        // Người ở gốc thấy cả hai nhánh; lọc theo nút đúng nút đó.
        let (_, page) = call(&app, "boss", "GET", &format!("/orders?org_id={a}"), None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 2);
        let (_, page) = call(&app, "boss", "GET", &format!("/orders?org_id={b}"), None).await;
        assert_eq!(page["data"], json!([]));
        audit_tenant(&app, &app.default_tenant()).await;
    })
    .await
    .unwrap();
}

/// Người mua: đơn của người khác, đơn khách vãng lai, đơn mở bằng mã của đơn khác đều trả lời như không có. Phiên không phải của chính họ thì không vào được `/me`.
#[tokio::test]
async fn nguoi_mua_chi_thay_don_cua_minh() {
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(LAN), Vec::<String>::new());
        let app = people(builder(test));
        let app = app.principal("lan-key", agent.via_api_key(Uuid::from_u128(0xc4ed)));
        let store = stock_up(app.build().await.unwrap()).await;
        let pan = store.goods("CHAO", 108_000, 20).await;
        let hers = store.buys("lan", &[(&pan, 1)], json!({"note": SECRET})).await;
        store.steps(&hers, &["confirm", "ship", "deliver"]).await;
        let (guest, key) = store.guest_buys(&[(&pan, 1)], json!({"note": SECRET})).await;
        let (other, other_key) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let part = hers["lines"][0]["parts"][0]["id"].clone();
        let back =
            json!({"key": "1", "reason": "damaged", "lines": [{"part_id": part, "quantity": 1}]});
        let missing = (404, "orders.order_not_found");
        for order in [&hers, &guest] {
            let uri = format!("/orders/me/{}", id(order));
            let commands = [
                ("GET", uri.clone(), None),
                ("POST", format!("{uri}/cancel"), Some(json!({"reason": "other"}))),
                ("POST", format!("{uri}/pay"), Some(json!({}))),
                ("POST", format!("{uri}/returns"), Some(back.clone())),
                ("POST", format!("{uri}/returns/{}/withdraw", Uuid::now_v7()), None),
            ];
            for (method, uri, body) in commands {
                refused(&store, "minh", method, &uri, body, missing).await;
            }
        }
        let (_, mine) = call(&store, "minh", "GET", "/orders/me", None).await;
        assert_eq!(mine["data"], json!([]));
        let (_, mine) = call(&store, "lan", "GET", "/orders/me", None).await;
        assert_eq!(mine["data"].as_array().unwrap().len(), 1);
        // Khách vãng lai: đúng số mà sai mã, đúng mã mà sai số, mã của đơn khác, đơn của tài khoản. Mọi câu trả lời giống hệt nhau.
        let mut answers = Vec::new();
        for (number, access) in [
            (&guest["number"], json!("0".repeat(64))),
            (&guest["number"], json!(other_key)),
            (&other["number"], json!(key)),
            (&hers["number"], json!(key)),
            (&hers["number"], json!("")),
            (&json!("DH000000-9999"), json!(key)),
        ] {
            let named = json!({"number": number, "access_key": access});
            for (uri, body) in [
                ("view", named.clone()),
                ("cancel", json!({"order": named, "cancel": {"reason": "other"}})),
                ("pay", json!({"order": named, "pay": {}})),
                ("returns", json!({"order": named, "return": back})),
                ("returns/withdraw", json!({"order": named, "return_id": Uuid::now_v7()})),
            ] {
                let uri = format!("/orders/guest/{uri}");
                let mut answer = refused(&store, "", "POST", &uri, Some(body), missing).await;
                answer
                    .as_object_mut()
                    .unwrap()
                    .retain(|name, _| name == "code" || name == "detail");
                answers.push(answer);
            }
        }
        answers.dedup();
        assert_eq!(answers.len(), 1, "{answers:?}");
        // Key của máy (cùng tài khoản) không phải là chính người đó.
        let own = (403, "orders.own_session_required");
        refused(&store, "lan-key", "GET", "/orders/me", None, own).await;
        refused(&store, "lan-key", "GET", &format!("/orders/me/{}", id(&hers)), None, own).await;
        let (status, _) = call(&store, "", "GET", "/orders/me", None).await;
        assert_eq!(status.as_u16(), 401);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mỗi việc một quyền: người có mọi quyền trừ đúng một quyền thì hỏng đúng các lệnh của quyền đó.
#[tokio::test]
async fn moi_viec_mot_quyen() {
    TestDatabase::run(async |test| {
        let mut app = people(builder(test));
        for (at, name) in ALL.iter().enumerate() {
            let rest: Vec<&str> = ALL.into_iter().filter(|one| one != name).collect();
            app = app.user(&format!("no-{name}"), 0x900 + at as u128, &rest);
        }
        let store = stock_up(app.build().await.unwrap()).await;
        let pan = store.goods("CHAO", 108_000, 20).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let uri = format!("/orders/{}", id(&order));
        let money = json!({"key": "9", "method": "cod", "amount_minor": 1});
        let missing = Uuid::now_v7();
        let entered = json!({"key": "x", "name": "X", "phone": "0912345678", "lines": [{"variant_id": pan, "quantity": 1}], "payment_method": "cod"});
        let mut table: Vec<(&str, &str, String, Option<Value>)> = vec![
            ("orders.read", "GET", "/orders".into(), None),
            ("orders.read", "GET", uri.clone(), None),
            ("orders.read", "GET", format!("{uri}/history"), None),
            ("orders.read", "GET", "/orders/returns".into(), None),
            ("orders.read", "GET", "/orders/shipping-methods".into(), None),
            ("orders.write", "POST", "/orders".into(), Some(entered)),
            ("orders.write", "PATCH", uri.clone(), Some(json!({"staff_note": "x"}))),
            ("orders.write", "POST", format!("{uri}/extend"), Some(json!({"until": "2026-12-24T00:00:00Z"}))),
            ("orders.discount", "POST", format!("{uri}/lower-price"), Some(json!({"shipping_fee_minor": 0}))),
            ("orders.cancel", "POST", format!("{uri}/cancel"), Some(json!({"reason": "other"}))),
            ("orders.payments.write", "POST", format!("{uri}/payments"), Some(money.clone())),
            ("orders.payments.reverse", "POST", format!("{uri}/payments/{missing}/reverse"), Some(json!({"note": "x"}))),
            ("orders.refund", "POST", format!("{uri}/refunds"), Some(money)),
            ("orders.refund", "POST", format!("{uri}/refunds/{missing}/settle"), Some(json!({"refunded": false}))),
            ("orders.returns.manage", "POST", format!("/orders/returns/{missing}/receive"), Some(json!({}))),
            ("orders.export", "GET", "/orders/export/orders".into(), None),
            ("orders.export", "GET", "/orders/export/lines".into(), None),
            ("orders.manage", "PUT", format!("/orders/settings/{}", root(&store).as_uuid()), Some(json!({}))),
            ("orders.manage", "DELETE", format!("/orders/shipping-methods/{missing}"), None),
        ];
        for step in ["confirm", "prepare", "complete", "hold-goods"] {
            table.push(("orders.write", "POST", format!("{uri}/{step}"), None));
        }
        table.push(("orders.fulfil", "POST", format!("{uri}/ship"), Some(json!({}))));
        table.push(("orders.fulfil", "POST", format!("{uri}/deliver"), Some(json!({}))));
        table.push(("orders.fulfil", "POST", format!("{uri}/undeliver"), Some(json!({"restock": true}))));
        for (permission, method, uri, body) in table {
            let who = format!("no-{permission}");
            for who in [who.as_str(), "nobody", "lan"] {
                let (status, answer) = call(&store, who, method, &uri, body.clone()).await;
                assert_eq!(status.as_u16(), 403, "{who} {method} {uri}: {answer}");
            }
            let (status, _) = call(&store, "", method, &uri, body).await;
            assert_eq!(status.as_u16(), 401, "{method} {uri}");
        }
        assert_eq!(store.seen(&order).await["status"], "pending");
        audit(&store).await;
    })
    .await
    .unwrap();
}
