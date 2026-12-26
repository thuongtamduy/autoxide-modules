//! hai khách thuê có cùng người dùng, cùng số đơn, cùng khoá.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::privacy::Subject;

use super::*;
use crate::api::{Orders, Parcel, PaymentOutcome, PaymentResult, RefundOutcome};

async fn open(app: &TestApp, who: &str, org: OrgId) -> (String, String) {
    let body = json!({"kind": "service", "org_id": org.as_uuid(), "translations": [{"locale": "vi", "name": format!("Hang {who}")}],
        "variants": [{"sku": "SKU", "price": {"amount_minor": 100_000}}]});
    let made = ok(app, who, "POST", "/catalog/products", Some(body)).await;
    ok(app, who, "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
    (id(&made["variants"][0]), text(&made["variants"][0]["id"]))
}

#[tokio::test]
async fn hai_khach_cung_moi_khoa() {
    TestDatabase::run(async |test| {
        let all = everything();
        // `one`, `two` chung một database; người dùng cùng ID ở cả hai.
        let app = builder(test)
            .tenant("one")
            .tenant("two")
            .user_in("one", "boss1", 1, &all)
            .user_in("two", "boss2", 1, &all)
            .user_in("one", "lan1", LAN, &[])
            .user_in("two", "lan2", LAN, &[])
            .domain("one", "one.example.com")
            .domain("two", "two.example.com")
            .build()
            .await
            .unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let (one, two) = (app.tenant("one").await.unwrap(), app.tenant("two").await.unwrap());
        let (v1, _) = open(&app, "boss1", root_of(one.id())).await;
        let (v2, _) = open(&app, "boss2", root_of(two.id())).await;
        // Khách vãng lai vào bằng tên miền.
        let guest = async |host: &str, uri: &str, body: Value| {
            let answer = app.post(&format!("/api/v1{uri}")).host(host).json(body).send().await.unwrap();
            (answer.status_code().as_u16(), answer.json())
        };
        let mut made = Vec::new();
        for (host, variant) in [("one.example.com", &v1), ("two.example.com", &v2)] {
            let (status, cart) = guest(host, "/orders/cart/lines", json!({"variant_id": variant, "quantity": 1})).await;
            assert_eq!(status, 200, "{cart}");
            let key = text(&cart["data"]["cart_key"]);
            let body = json!({"cart_key": key, "checkout_key": "k", "expected_total_minor": 100_000, "name": format!("Ada {host}"), "email": "ada@example.com", "payment_method": "cod"});
            let (status, placed) = guest(host, "/orders/checkout", body.clone()).await;
            assert_eq!(status, 200, "{placed}");
            made.push((placed["data"].clone(), key, body));
        }
        assert_eq!(made[0].0["order"]["number"], made[1].0["order"]["number"]);
        assert_ne!(made[0].0["access_key"], made[1].0["access_key"]);
        let named = |at: usize| json!({"number": made[at].0["order"]["number"], "access_key": made[at].0["access_key"]});
        let hosts = ["one.example.com", "two.example.com"];
        for (at, host) in hosts.iter().enumerate() {
            assert_eq!(guest(host, "/orders/guest/view", named(at)).await.0, 200);
            for (uri, body) in [
                ("view", named(1 - at)),
                ("cancel", json!({"order": named(1 - at), "cancel": {"reason": "other"}})),
                ("pay", json!({"order": named(1 - at), "pay": {}})),
            ] {
                let (status, answer) = guest(host, &format!("/orders/guest/{uri}"), body).await;
                assert_eq!((status, &answer["code"]), (404, &json!("orders.order_not_found")));
            }
            // Giỏ của bên kia: rỗng, và lệnh đặt cũ của bên kia gửi sang đây không ra đơn nào.
            let (_, cart) = guest(host, "/orders/cart/view", json!({"cart_key": made[1 - at].1})).await;
            assert_eq!(cart["data"]["lines"], json!([]));
            let (status, answer) = guest(host, "/orders/checkout", made[1 - at].2.clone()).await;
            assert_eq!((status, &answer["code"]), (409, &json!("orders.cart_empty")));
        }
        // Cùng một người dùng ở hai khách thuê, cùng khoá đặt hàng.
        let mut own = Vec::new();
        for (who, variant) in [("lan1", &v1), ("lan2", &v2)] {
            ok(&app, who, "POST", "/orders/cart/lines", Some(json!({"variant_id": variant, "quantity": 1}))).await;
            let body = json!({"checkout_key": "same", "expected_total_minor": 100_000, "name": "Lan", "phone": "0912345678", "payment_method": "cod"});
            own.push(ok(&app, who, "POST", "/orders/checkout", Some(body)).await["order"].clone());
        }
        assert_ne!(own[0]["id"], own[1]["id"]);
        for (who, theirs) in [("lan1", &own[1]), ("lan2", &own[0])] {
            let (_, page) = call(&app, who, "GET", "/orders/me", None).await;
            assert_eq!(page["data"].as_array().unwrap().len(), 1);
            refused(&app, who, "GET", &format!("/orders/me/{}", id(theirs)), None, (404, "orders.order_not_found")).await;
            refused(&app, who, "POST", &format!("/orders/me/{}/cancel", id(theirs)), Some(json!({"reason": "other"})), (404, "orders.order_not_found")).await;
        }
        // Trait cho module khác, với khách thuê sai.
        let orders = app.api::<dyn Orders>().unwrap();
        let key = uuid(&id(&own[0]));
        assert!(orders.orders(&two, &[key]).await.unwrap().is_empty());
        assert_eq!(orders.orders(&one, &[key]).await.unwrap().len(), 1);
        let who = Actor::system();
        let paid = PaymentOutcome::Paid { amount_minor: 1, currency: Currency::VND };
        let mut codes = vec![
            orders.shipped(&two, who, key, Parcel::default()).await.unwrap_err(),
            orders.delivered(&two, who, key, None).await.unwrap_err(),
            orders.undelivered(&two, who, key, true).await.unwrap_err(),
        ];
        codes.push(orders.payment_result(&two, "fakepay", PaymentResult::new(key, "T", paid)).await.unwrap_err());
        codes.push(orders.refund_result(&two, "fakepay", key, RefundOutcome::Refused).await.unwrap_err());
        assert!(codes.iter().all(|error| error.code().ends_with("_not_found")));
        drain(&app).await;
        // Xoá theo email ở một khách thuê không chạm khách thuê kia.
        for who in ["boss1", "boss2"] {
            let guest = if who == "boss1" { &made[0].0 } else { &made[1].0 };
            ok(&app, who, "POST", &format!("/orders/{}/cancel", id(&guest["order"])), Some(json!({"reason": "other"}))).await;
        }
        let ask = Subject::Email("ada@example.com".to_owned());
        app.modules().personal_data().subjects().erase(&one, &ask).await.unwrap();
        let left = app.modules().personal_data().subjects().export(&two, &ask).await.unwrap();
        assert_eq!(left["orders"]["orders"].as_array().unwrap().len(), 1);
        assert!(!left["orders"].to_string().contains("Ada one"));
        // Nhân viên: khách hàng, hàng, cách giao, nút của khách thuê kia đều như không có.
        let theirs = id(&ok(&app, "boss1", "POST", "/customers", Some(json!({"org_id": root_of(one.id()).as_uuid(), "name": "Ada one"}))).await);
        let method = json!({"org_id": root_of(one.id()).as_uuid(), "method": {"name": "x", "fee_minor": 0}});
        let method = id(&ok(&app, "boss1", "POST", "/orders/shipping-methods", Some(method)).await);
        let base = json!({"key": "z", "org_id": root_of(two.id()).as_uuid(), "name": "X", "phone": "0912345678", "payment_method": "cod", "lines": [{"variant_id": v2, "quantity": 1}]});
        for change in [json!({"customer_id": theirs}), json!({"lines": [{"variant_id": v1, "quantity": 1}]}), json!({"org_id": root_of(one.id()).as_uuid()})] {
            let fresh = Uuid::now_v7().to_string();
            let mut answers = Vec::new();
            for (theirs_id, swap) in [(true, false), (false, true)] {
                let mut body = base.clone();
                merge(&mut body, change.clone());
                let mut raw = body.to_string();
                for known in [&theirs, &v1, &method, &root_of(one.id()).as_uuid().to_string()] {
                    if swap {
                        raw = raw.replace(known.as_str(), &fresh);
                    }
                }
                let (status, answer) = call(&app, "boss2", "POST", "/orders", Some(serde_json::from_str(&raw).unwrap())).await;
                let mut shown = answer.to_string();
                for known in [&theirs, &v1, &method, &root_of(one.id()).as_uuid().to_string(), &fresh] {
                    shown = shown.replace(known.as_str(), "ID");
                }
                let _ = theirs_id;
                answers.push((status, shown));
            }
            assert_eq!(answers[0], answers[1]);
        }
        // Hết hạn ở khách này không huỷ đơn khách kia sớm hơn; số liệu riêng.
        for (who, count) in [("boss1", 1), ("boss2", 1)] {
            let (_, figures) = call(&app, who, "GET", "/kernel/figures?limit=100", None).await;
            let waiting = figures["data"].as_array().unwrap().iter().find(|one| one["id"] == "orders.waiting").unwrap().clone();
            assert_eq!(waiting["count"], json!(count), "{waiting}");
            let (_, found) = call(&app, who, "GET", "/kernel/find?q=DH261220-0002", None).await;
            assert_eq!(found.to_string().matches("DH261220-0002").count(), 1, "{found}");
        }
        drain(&app).await;
        let mails = app.api::<FakeMailer>().unwrap();
        for (at, _) in hosts.iter().enumerate() {
            let key = text(&made[at].0["access_key"]);
            assert_eq!(mails.sent().iter().filter(|mail| mail.text.contains(&key)).count(), 1);
        }
        audit_tenant(&app, &one).await;
        audit_tenant(&app, &two).await;
    })
    .await
    .unwrap();
}
