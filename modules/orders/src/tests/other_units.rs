//! cách ly giữa các nút của cây tổ chức.

use autoxide_kernel::access::Scope;
use autoxide_testkit::tool;

use super::*;

fn grants(names: &[&'static str]) -> Vec<(&'static str, Scope)> {
    names.iter().map(|name| (*name, Scope::Subtree)).collect()
}

/// (mã HTTP, thân đã bỏ ID của request).
async fn plain(app: &TestApp, who: &str, uri: &str, body: Value) -> (u16, Value) {
    let (status, mut answer) = call(app, who, "POST", uri, Some(body)).await;
    if let Some(answer) = answer.as_object_mut() {
        for name in ["request_id", "trace_id", "instance"] {
            answer.remove(name);
        }
    }
    (status.as_u16(), answer)
}

async fn by_mcp(app: &TestApp, who: &str, name: &str, args: Value) -> (bool, String) {
    let client = app.mcp(who).await.unwrap();
    let answer = client.call_tool(tool(&format!("orders.{name}"), args)).await;
    client.cancel().await.unwrap();
    match answer {
        Ok(answer) => {
            let mut shown = serde_json::to_value(&answer).unwrap();
            strip(&mut shown);
            (answer.is_error == Some(true), shown.to_string())
        }
        Err(error) => (true, error.to_string()),
    }
}

fn strip(value: &mut Value) {
    match value {
        Value::Object(all) => {
            for name in ["request_id", "trace_id", "instance"] {
                all.remove(name);
            }
            all.values_mut().for_each(strip);
        }
        Value::Array(all) => all.iter_mut().for_each(strip),
        Value::String(text) => {
            if let Ok(mut inner) = serde_json::from_str::<Value>(text)
                && inner.is_object()
            {
                strip(&mut inner);
                *text = inner.to_string();
            }
        }
        _ => {}
    }
}

/// Khách không xem được phải giống hệt khách không có, ở mọi đường của lệnh nhập đơn.
#[tokio::test]
async fn khach_khong_thay_nhu_khong_co() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let mut all = everything();
        all.push("customers.merge");
        let app = people(builder(test))
            .user("chief", 0xc41ef, &all)
            .member("south", 0x20, tree.b, &grants(&everything()))
            // Chỉ nhập đơn ở B, không quyền nào của `customers`.
            .member("seller", 0x21, tree.b, &grants(&["orders.write", "orders.discount"]))
            .build()
            .await
            .unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let tree = tree.plant(&app.default_tenant()).await;
        let (root, a, b) = (tree.root.as_uuid(), tree.a.as_uuid(), tree.b.as_uuid());
        // Bảng giá riêng, khách ở A trong nhóm đó, có địa chỉ, có tài khoản, bị chặn, đã gộp.
        let service = goods_at(&app, "SUA", 50_000, None, Some(tree.b), "service").await;
        let list = ok(&app, "boss", "POST", "/catalog/price-lists", Some(json!({"name": "S", "org_id": root}))).await;
        let price = json!({"price_list_id": list["id"], "tax_included": true, "items": [{"variant_id": service, "amount_minor": 1_000}]});
        ok(&app, "boss", "POST", "/catalog/price-changes", Some(price)).await;
        let group = ok(&app, "boss", "POST", "/customers/groups", Some(json!({"name": "S", "price_list_id": list["id"], "org_id": root}))).await;
        let mut hidden = Vec::new();
        for (n, org) in [(1, a), (2, a), (3, root), (4, a), (5, a), (6, b)] {
            let body = json!({"org_id": org, "name": format!("BIMATCUAA{n}"), "email": format!("bimat{n}@example.com"), "phone": format!("091234567{n}")});
            hidden.push(id(&ok(&app, "boss", "POST", "/customers", Some(body)).await));
        }
        let here = hidden.pop().unwrap();
        ok(&app, "boss", "POST", &format!("/customers/groups/{}/members", id(&group)), Some(json!({"add": [hidden[0], here]}))).await;
        // Chặn khách thứ hai.
        ok(&app, "boss", "PATCH", &format!("/customers/{}", hidden[1]), Some(json!({"status": "blocked"}))).await;
        // Khách thứ tư (A) gộp vào thứ năm (A).
        let body = json!({"source_id": hidden[3], "source_version": "*"});
        ok(&app, "chief", "POST", &format!("/customers/{}/merge", hidden[4]), Some(body)).await;
        let lan = ok(&app, "lan", "PATCH", "/customers/me", Some(json!({"name": "BIMATCUAA9", "email": "lan@example.com"}))).await;
        hidden.push(id(&lan));
        let saved = json!({"recipient_name": "BIMATCUAA", "recipient_phone": "0912345678", "province_code": "01", "commune_code": "00004", "line": "BIMATCUAA 1"});
        let saved = id(&ok(&app, "boss", "POST", &format!("/customers/{}/addresses", hidden[0]), Some(saved)).await);
        drain(&app).await;

        // Đơn có sẵn: boss đã nhập ở B cho khách của A bằng khoá `used`; south nhập không khách bằng khoá `mine`.
        let base = |key: &str, customer: Option<&str>| {
            json!({"key": key, "org_id": b, "customer_id": customer, "payment_method": "cod", "lines": [{"variant_id": service, "quantity": 1}]})
        };
        let theirs = ok(&app, "boss", "POST", "/orders", Some(base("used", Some(&hidden[0])))).await;
        let mut own = base("mine", None);
        merge(&mut own, json!({"name": "X", "phone": "0912000111"}));
        ok(&app, "south", "POST", "/orders", Some(own)).await;

        let shapes = [
            ("thường", json!({})),
            ("khoá boss đã dùng", json!({"key": "used"})),
            ("khoá của mình", json!({"key": "mine"})),
            ("địa chỉ đã lưu", json!({"address": {"saved_id": saved}})),
            ("tên gửi kèm", json!({"name": "Y", "phone": "0912000222"})),
            ("tổng sai", json!({"expected_total_minor": 1})),
            ("tổng giá nhóm", json!({"expected_total_minor": 1_000})),
            ("mã giảm giá", json!({"discount_codes": ["X"]})),
            ("giảm tay sai", json!({"discount": {"percent": "300", "label": "x"}})),
            ("hàng không có", json!({"lines": [{"variant_id": Uuid::now_v7(), "quantity": 1}]})),
            ("quá nhiều", json!({"lines": [{"variant_id": service, "quantity": 100_001}]})),
            ("cách trả sai", json!({"payment_method": "x"})),
            ("cách giao lạ", json!({"shipping_method": "x"})),
        ];
        let mut wrong = Vec::new();
        for who in ["south", "seller"] {
            for (what, change) in &shapes {
                let mut missing = base("k9", Some(&Uuid::now_v7().to_string()));
                merge(&mut missing, change.clone());
                let control = plain(&app, who, "/orders", missing.clone()).await;
                let mcp = by_mcp(&app, who, "create_order", missing).await;
                for customer in &hidden {
                    let mut body = base("k9", Some(customer));
                    merge(&mut body, change.clone());
                    let answer = plain(&app, who, "/orders", body.clone()).await;
                    if answer != control {
                        wrong.push(format!("REST {who} {what} {customer}: {answer:?} khác {control:?}"));
                    }
                    let answer = by_mcp(&app, who, "create_order", body).await;
                    if answer != mcp {
                        wrong.push(format!("MCP {who} {what} {customer}: {answer:?} khác {mcp:?}"));
                    }
                }
            }
        }
        // Đối chứng: khách của chính B thì nhập được, ra giá nhóm.
        for who in ["south", "seller"] {
            let made = ok(&app, who, "POST", "/orders", Some(base(&format!("ok-{who}"), Some(&here)))).await;
            assert_eq!(minor(&made, "total_minor"), 1_000);
        }
        // Danh sách của south: đơn của khách A ở nút B là đơn của B, thấy được; không đơn nào khác vừa mọc ra.
        let (_, page) = call(&app, "south", "GET", "/orders", None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 4);
        assert_eq!(theirs["status"], "pending");
        assert!(wrong.is_empty(), "{} chỗ lộ", wrong.len());
    })
    .await
    .unwrap();
}

/// Quyền ở nút này, quyền kia ở nút khác: không ghép lại thành một.
#[tokio::test]
async fn quyen_o_hai_nut_khong_ghep() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let mixed = |at_a: &[&'static str], at_b: &[&'static str]| {
            use autoxide_kernel::access::Grant;
            let one = |org: OrgId| move |name: &&'static str| ((*name).to_owned(), Grant::new(org, Scope::Subtree));
            at_a.iter().map(one(tree.a)).chain(at_b.iter().map(one(tree.b))).collect::<Vec<_>>()
        };
        let principal = |user: u128, grants| {
            autoxide_kernel::access::Principal::with_grants(Uuid::from_u128(user), grants)
        };
        let rest = |without: &str| ALL.into_iter().filter(|name| *name != without).collect::<Vec<_>>();
        let mut app = people(builder(test));
        for (at, name) in ALL.iter().enumerate() {
            // Có `name` chỉ ở B, mọi quyền khác chỉ ở A.
            app = app.principal(&format!("m-{name}"), principal(0x700 + at as u128, mixed(&rest(name), &[name])));
        }
        // Người giao hàng không có `orders.read` ở đâu; quyền lùi ngày ở nút khác, hay không có.
        let app = app
            .principal("courier-b", principal(0x801, mixed(&["orders.fulfil"], &["orders.deliveries.backdate"])))
            .principal("courier", principal(0x802, mixed(&["orders.fulfil"], &[])))
            .principal("courier-ok", principal(0x803, mixed(&["orders.fulfil", "orders.deliveries.backdate"], &[])));
        let app = app.build().await.unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let tree = tree.plant(&app.default_tenant()).await;
        let (a, a1) = (tree.a.as_uuid(), tree.a1.as_uuid());
        let service = goods_at(&app, "SUA", 50_000, None, Some(tree.a), "service").await;
        let body = |key: &str, org: Uuid| json!({"key": key, "org_id": org, "name": "X", "phone": "0912000111", "payment_method": "cod", "lines": [{"variant_id": service, "quantity": 1}]});
        let mut seen = Vec::new();
        for (n, org) in [a, a1].into_iter().enumerate() {
            let order = ok(&app, "boss", "POST", "/orders", Some(body(&format!("o{n}"), org))).await;
            let uri = format!("/orders/{}", id(&order));
            let steps: Vec<(&str, &str, String, Value, &str, Value)> = vec![
                ("orders.discount", "POST", format!("{uri}/lower-price"), json!({"discount": {"amount_minor": 1, "label": "x"}}), "lower_order_price", json!({"id": id(&order), "version": "*", "discount": {"amount_minor": 1, "label": "x"}})),
                ("orders.discount", "POST", "/orders".into(), { let mut b = body("d", org); b["discount"] = json!({"amount_minor": 1, "label": "x"}); b }, "create_order", { let mut b = body("d", org); b["discount"] = json!({"amount_minor": 1, "label": "x"}); b }),
                ("orders.discount", "POST", "/orders".into(), { let mut b = body("d", org); b["shipping_fee_minor"] = json!(0); b }, "create_order", { let mut b = body("d", org); b["shipping_fee_minor"] = json!(0); b }),
                ("orders.write", "POST", "/orders".into(), body("w", org), "create_order", body("w", org)),
                ("orders.write", "POST", format!("{uri}/confirm"), json!({}), "confirm_order", json!({"id": id(&order)})),
                ("orders.write", "PATCH", uri.clone(), json!({"staff_note": "x"}), "update_order", json!({"id": id(&order), "version": "*", "staff_note": "x"})),
                ("orders.cancel", "POST", format!("{uri}/cancel"), json!({"reason": "other"}), "cancel_order", json!({"id": id(&order), "reason": "other"})),
                ("orders.payments.write", "POST", format!("{uri}/payments"), json!({"key": "1", "method": "cod", "amount_minor": 1}), "record_payment", json!({"id": id(&order), "payment": {"key": "1", "method": "cod", "amount_minor": 1}})),
                ("orders.refund", "POST", format!("{uri}/refunds"), json!({"key": "1", "method": "cod", "amount_minor": 1}), "refund_order", json!({"id": id(&order), "refund": {"key": "1", "method": "cod", "amount_minor": 1}})),
                ("orders.fulfil", "POST", format!("{uri}/ship"), json!({}), "ship_order", json!({"id": id(&order)})),
                ("orders.manage", "PUT", format!("/orders/settings/{org}"), json!({"cod": false}), "set_order_settings", json!({"org_id": org, "version": "*", "own": {"cod": false}})),
                ("orders.manage", "POST", "/orders/shipping-methods".into(), json!({"org_id": org, "method": {"name": "x", "fee_minor": 0}}), "create_shipping_method", json!({"org_id": org, "method": {"name": "x", "fee_minor": 0}})),
                ("orders.read", "GET", uri.clone(), Value::Null, "get_order", json!({"id": id(&order)})),
                ("orders.read", "GET", format!("{uri}/history"), Value::Null, "list_order_history", json!({"id": id(&order)})),
                ("orders.read", "GET", format!("/orders/settings/{org}"), Value::Null, "get_order_settings", json!({"org_id": org})),
            ];
            for (permission, verb, uri, body, tool, args) in steps {
                let who = format!("m-{permission}");
                let body = Some(body).filter(|body| !body.is_null());
                let (status, _) = call(&app, &who, verb, &uri, body).await;
                let (error, _) = by_mcp(&app, &who, tool, args).await;
                if status.is_success() || !error {
                    seen.push(format!("{who} {verb} {uri}"));
                }
            }
            for (who, uri) in [("m-orders.read", "/orders"), ("m-orders.read", "/orders/returns"), ("m-orders.read", "/orders/shipping-methods")] {
                let (_, page) = call(&app, who, "GET", uri, None).await;
                assert_eq!(page["data"], json!([]), "{uri}");
            }
            let file = app.get("/api/v1/orders/export/orders").token("m-orders.export").send().await.unwrap();
            assert_eq!(file.text().trim_start_matches('\u{feff}').lines().count(), 1, "{}", file.text());
            // Trả hàng: người có mọi thứ ở A trừ `returns.manage` (ở B).
            for step in ["confirm", "ship"] {
                ok(&app, "boss", "POST", &format!("{uri}/{step}"), Some(json!({}))).await;
            }
            app.clock().advance(Duration::from_days(9));
            let far = json!({"delivered_at": Timestamp::now()});
            let _ = far;
        }
        assert!(seen.is_empty(), "{seen:#?}");
        // Lùi ngày: đơn giao 9 ngày trước.
        let order = ok(&app, "boss", "POST", "/orders", Some(body("late", a))).await;
        let uri = format!("/orders/{}", id(&order));
        for step in ["confirm", "ship"] {
            ok(&app, "boss", "POST", &format!("{uri}/{step}"), Some(json!({}))).await;
        }
        let shipped = ok(&app, "boss", "GET", &uri, None).await["shipped_at"].clone();
        app.clock().advance(Duration::from_days(9));
        let late = json!({"delivered_at": shipped});
        for who in ["m-orders.deliveries.backdate", "courier-b", "courier"] {
            let (status, answer) = call(&app, who, "POST", &format!("{uri}/deliver"), Some(late.clone())).await;
            let (error, _) = by_mcp(&app, who, "deliver_order", json!({"id": id(&order), "delivered_at": shipped})).await;
            // Người giao được đơn này mà không được lùi xa thì phải biết là thiếu quyền, không phải không có đơn.
            let expected = if who == "courier" { 403 } else { status.as_u16() };
            assert!(!status.is_success() && error && status.as_u16() == expected, "{who}: {answer}");
        }
        assert_eq!(ok(&app, "boss", "GET", &uri, None).await["status"], "shipped");
        // Đối chứng: người giao không có `orders.read` mà có quyền lùi ngày thì ghi được, nên đơn không hề "ẩn" với họ.
        ok(&app, "courier-ok", "POST", &format!("{uri}/deliver"), Some(late)).await;
    })
    .await
    .unwrap();
}

/// Hàng, cách giao, kho, giá, cài đặt của nút khác.
#[tokio::test]
async fn hang_cach_giao_kho_cua_nut_khac() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let app = people(builder(test))
            .member("south", 0x20, tree.b, &grants(&everything()))
            .build()
            .await
            .unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let tree = tree.plant(&app.default_tenant()).await;
        let (root, a, b) = (tree.root.as_uuid(), tree.a.as_uuid(), tree.b.as_uuid());
        let house = |code: &str, org: Uuid| json!({"code": code, "name": code, "org_id": org});
        let house_a = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house("A", a))).await);
        let shared = goods_at(&app, "CHUNG", 50_000, None, None, "physical").await;
        let theirs = goods_at(&app, "CUAA", 50_000, None, Some(tree.a), "physical").await;
        for variant in [&shared, &theirs] {
            let body = json!({"warehouse_id": house_a, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": variant, "quantity": 7}]});
            ok(&app, "boss", "POST", "/inventory/movements", Some(body)).await;
        }
        let method = |org: Uuid, name: &str| json!({"org_id": org, "method": {"name": name, "fee_minor": 5_000}});
        let of_a = id(&ok(&app, "boss", "POST", "/orders/shipping-methods", Some(method(a, "BIMATCUAA"))).await);
        let of_root = id(&ok(&app, "boss", "POST", "/orders/shipping-methods", Some(method(root, "Chung"))).await);
        ok(&app, "boss", "PUT", &format!("/orders/settings/{a}"), Some(json!({"bank_instructions": "BIMATCUAA"}))).await;
        let body = |variant: &str, method: &str, key: &str| json!({"key": key, "org_id": b, "name": "X", "phone": "0912000111", "payment_method": "cod",
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": method, "lines": [{"variant_id": variant, "quantity": 1}]});
        let missing = Uuid::now_v7().to_string();
        // Hàng của A ở nút B: như hàng không có.
        let mut answers = Vec::new();
        for variant in [&theirs, &missing] {
            let (status, answer) = plain(&app, "south", "/orders", body(variant, &of_root, "x")).await;
            answers.push((status, answer.to_string().replace(variant.as_str(), "ID")));
        }
        assert_eq!(answers[0], answers[1]);
        // Hàng chung, kho chỉ có ở A: B không lấy được hàng của A.
        let (status, answer) = plain(&app, "south", "/orders", body(&shared, &of_root, "x")).await;
        assert_eq!(status, 409);
        assert!(answer.to_string().contains("chỉ còn bán được 0"), "{answer}");
        // Kho ở B thì được; cách giao của A như cách giao không có.
        let house_b = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house("B", b))).await);
        let receipt = json!({"warehouse_id": house_b, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": shared, "quantity": 5}]});
        ok(&app, "boss", "POST", "/inventory/movements", Some(receipt)).await;
        let mut answers = Vec::new();
        for method in [&of_a, &missing] {
            answers.push(plain(&app, "south", "/orders", body(&shared, method, "x")).await);
        }
        assert_eq!(answers[0], answers[1]);
        let made = ok(&app, "south", "POST", "/orders", Some(body(&shared, &of_root, "x"))).await;
        assert_eq!(minor(&made, "total_minor"), 55_000);
        // South thấy cách giao nào? Của gốc áp cho đơn của họ.
        let (_, page) = call(&app, "south", "GET", "/orders/shipping-methods", None).await;
        assert!(!page.to_string().contains("BIMATCUAA"));
        let own = ok(&app, "south", "GET", &format!("/orders/settings/{b}"), None).await;
        assert!(!own.to_string().contains("BIMATCUAA"));
        // Nút không có và nút của người khác: cùng câu trả lời.
        for (verb, uri) in [("GET", "/orders/settings/"), ("PUT", "/orders/settings/")] {
            let mut answers = Vec::new();
            for org in [a, Uuid::now_v7()] {
                let body = (verb == "PUT").then(|| json!({}));
                let (status, answer) = call(&app, "south", verb, &format!("{uri}{org}"), body).await;
                answers.push((status, answer["code"].clone()));
            }
            assert_eq!(answers[0], answers[1]);
        }
        let mut answers = Vec::new();
        for org in [a, root, Uuid::now_v7()] {
            let mut one = body(&shared, &of_root, "y");
            one["org_id"] = json!(org);
            let (status, answer) = plain(&app, "south", "/orders", one).await;
            answers.push((status, answer.to_string().replace(&org.to_string(), "ID")));
        }
        assert!(answers.windows(2).all(|two| two[0] == two[1]), "{answers:?}");
        audit_tenant(&app, &app.default_tenant()).await;
    })
    .await
    .unwrap();
}
