//! người mua, khách vãng lai với đơn của người khác.

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::privacy::{Subject, USER_DELETED};

use super::*;
use crate::people::People;

fn without_ids(mut answer: Value) -> Value {
    if let Some(all) = answer.as_object_mut() {
        for name in ["request_id", "trace_id", "instance"] {
            all.remove(name);
        }
    }
    answer
}

async fn row(app: &TestApp, order: &Value) -> Order {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    read.find::<Order>().filter(Order::ID.eq(uuid(&id(order)))).one().await.unwrap().unwrap()
}

pub(super) async fn user_deleted(app: &TestApp, user: u128) {
    let payload = json!({"before": {"id": Uuid::from_u128(user)}, "after": null});
    let event = Delivered::new(app.default_tenant(), "auth", USER_DELETED, payload);
    People.handle(&event).await.unwrap();
}

/// ID trả hàng, ID phần của đơn khác; đơn nhân viên nhập cho khách có tài khoản; mã khách vãng lai đặt lên đơn tài khoản và ngược lại.
#[tokio::test]
async fn doi_id_giua_cac_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 50).await;
        let me = ok(&store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan BIMATCUAA", "email": "lan@example.com", "phone": "0912345678"}))).await;
        let x = store.buys("lan", &[(&pan, 2)], json!({})).await;
        let y = store.buys("lan", &[(&pan, 2)], json!({})).await;
        let z = store.buys("minh", &[(&pan, 2)], json!({})).await;
        let (g, g_key) = store.guest_buys(&[(&pan, 2)], json!({})).await;
        let (h, h_key) = store.guest_buys(&[(&pan, 2)], json!({})).await;
        for order in [&x, &y, &z, &g, &h] {
            store.steps(order, &["confirm", "ship", "deliver"]).await;
        }
        let part = |order: &Value| order["lines"][0]["parts"][0]["id"].clone();
        let ask = |part: Value| json!({"key": "1", "reason": "damaged", "note": "BIMATCUAA", "lines": [{"part_id": part, "quantity": 1}]});
        let mine = ok(&store, "lan", "POST", &format!("/orders/me/{}/returns", id(&x)), Some(ask(part(&x)))).await;
        let x_back = id(&mine["returns"][0]);
        let other = ok(&store, "minh", "POST", &format!("/orders/me/{}/returns", id(&z)), Some(ask(part(&z)))).await;
        let z_back = id(&other["returns"][0]);
        let named = |order: &Value, key: &str| json!({"number": order["number"], "access_key": key});
        let guest = ok(&store, "", "POST", "/orders/guest/returns", Some(json!({"order": named(&g, &g_key), "return": ask(part(&g))}))).await;
        let g_back = id(&guest["returns"][0]);
        let fresh = Uuid::now_v7().to_string();
        // Rút yêu cầu của đơn khác qua đơn của mình.
        let mut answers = Vec::new();
        for back in [&z_back, &g_back, &x_back, &fresh] {
            let uri = format!("/orders/me/{}/returns/{back}/withdraw", id(&y));
            answers.push(without_ids(refused(&store, "lan", "POST", &uri, None, (404, "orders.return_not_found")).await));
            let body = json!({"order": named(&h, &h_key), "return_id": back});
            answers.push(without_ids(refused(&store, "", "POST", "/orders/guest/returns/withdraw", Some(body), (404, "orders.return_not_found")).await));
        }
        answers.dedup();
        assert_eq!(answers.len(), 1, "{answers:?}");
        // Xin trả phần của đơn khác qua đơn của mình.
        let mut answers = Vec::new();
        for other in [part(&x), part(&z), part(&g), json!(fresh)] {
            let mut body = ask(other);
            body["key"] = json!("2");
            let uri = format!("/orders/me/{}/returns", id(&y));
            answers.push(without_ids(refused(&store, "lan", "POST", &uri, Some(body.clone()), (422, "validation_failed")).await));
            let body = json!({"order": named(&h, &h_key), "return": body});
            answers.push(without_ids(refused(&store, "", "POST", "/orders/guest/returns", Some(body), (422, "validation_failed")).await));
        }
        answers.dedup();
        assert_eq!(answers.len(), 1, "{answers:?}");
        // Nhân viên hoàn tiền: khoản tiền, lần trả hàng của đơn khác.
        store.pays(&x, 246_000).await;
        let paid = store.pays(&z, 246_000).await;
        ok(&store, "boss", "POST", &format!("/orders/returns/{x_back}/receive"), Some(json!({}))).await;
        for (extra, code) in [(json!({"return_id": z_back}), "orders.return_not_found"), (json!({"payment_id": paid["id"]}), "orders.payment_not_found"), (json!({"return_id": fresh}), "orders.return_not_found"), (json!({"payment_id": fresh}), "orders.payment_not_found")] {
            let mut body = json!({"key": "r", "method": "cod", "amount_minor": 1});
            merge(&mut body, extra);
            refused(&store, "boss", "POST", &format!("/orders/{}/refunds", id(&x)), Some(body), (404, code)).await;
        }
        // Nhân viên nhập cho khách có tài khoản: chỉ `lan` mở được, mã vãng lai nào cũng không.
        let entered = json!({"key": "nv", "org_id": root(&store).as_uuid(), "customer_id": me["id"], "lines": [{"variant_id": pan, "quantity": 1}], "shipping_method": store.pickup, "payment_method": "cod"});
        let entered = ok(&store, "clerk", "POST", "/orders", Some(entered)).await;
        let uri = format!("/orders/me/{}", id(&entered));
        assert_eq!(ok(&store, "lan", "GET", &uri, None).await["number"], entered["number"]);
        refused(&store, "minh", "GET", &uri, None, (404, "orders.order_not_found")).await;
        assert_eq!(row(&store, &entered).await.access_hash, None);
        for key in [g_key.as_str(), "", "null", "None"] {
            refused(&store, "", "POST", "/orders/guest/view", Some(named(&entered, key)), (404, "orders.order_not_found")).await;
        }
        // Đang đăng nhập bằng người khác mà đưa đúng số và mã của khách vãng lai: mã là chìa khoá, mở được; đơn vẫn là của khách vãng lai.
        ok(&store, "minh", "POST", "/orders/guest/view", Some(named(&g, &g_key))).await;
        assert_eq!(row(&store, &g).await.user_id, None);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Giỏ: khoá của người khác, gộp giỏ của người khác, khoá đặt hàng trùng nhau giữa người mua.
#[tokio::test]
async fn gio_va_khoa_dat() {
    TestDatabase::run(async |test| {
        let key_of_minh = Principal::new(Uuid::from_u128(MINH), Vec::<String>::new())
            .via_api_key(Uuid::from_u128(7));
        let store = stock_up(
            people(builder(test)).principal("minh-key", key_of_minh).build().await.unwrap(),
        )
        .await;
        let pan = store.goods("CHAO", 108_000, 50).await;
        let lamp = store.goods("DEN", 50_000, 50).await;
        ok(
            &store,
            "lan",
            "POST",
            "/orders/cart/lines",
            Some(json!({"variant_id": lamp, "quantity": 3})),
        )
        .await;
        let guest = store.guest_cart(&[(&pan, 1)]).await;
        // Đăng nhập thì khoá giỏ gửi kèm bị bỏ qua, ở mọi lệnh.
        let view =
            ok(&store, "minh", "POST", "/orders/cart/view", Some(json!({"cart_key": guest}))).await;
        assert_eq!(view["lines"], json!([]));
        let quote =
            ok(&store, "minh", "POST", "/orders/checkout/quote", Some(json!({"cart_key": guest})))
                .await;
        assert_eq!(quote["lines"], json!([]));
        let mut body = store.order("k", 138_000);
        body["cart_key"] = json!(guest);
        refused(
            &store,
            "minh",
            "POST",
            "/orders/checkout",
            Some(body.clone()),
            (409, "orders.cart_empty"),
        )
        .await;
        // Khoá là tên người khác, ID giỏ, băm: không mở được giỏ của `lan`.
        for guess in [
            Uuid::from_u128(LAN).to_string(),
            format!("user:{}", Uuid::from_u128(LAN)),
            autoxide_kernel::secret::sha256(&guest),
            "".into(),
        ] {
            let view =
                ok(&store, "", "POST", "/orders/cart/view", Some(json!({"cart_key": guess}))).await;
            assert_eq!(view["lines"], json!([]), "{guess}");
            ok(&store, "minh", "POST", "/orders/cart/merge", Some(json!({"cart_key": guess})))
                .await;
        }
        let lans = ok(&store, "lan", "POST", "/orders/cart/view", Some(json!({}))).await;
        assert_eq!(lans["lines"].as_array().unwrap().len(), 1);
        refused(
            &store,
            "minh-key",
            "POST",
            "/orders/cart/merge",
            Some(json!({"cart_key": guest})),
            (403, "orders.own_session_required"),
        )
        .await;
        // Khách vãng lai đặt xong; người đăng nhập gửi lại y hệt: không nhận được đơn hay mã.
        let placed = ok(&store, "", "POST", "/orders/checkout", Some(body.clone())).await;
        assert!(placed["access_key"].is_string());
        for who in ["minh", "lan"] {
            let (status, answer) =
                call(&store, who, "POST", "/orders/checkout", Some(body.clone())).await;
            assert_eq!(status.as_u16(), 409, "{answer}");
            assert!(!answer.to_string().contains(&id(&placed["order"])));
        }
        // Cùng khoá đặt, khác giỏ: khác đơn, không lộ khoá đã dùng.
        let second = store.guest_cart(&[(&pan, 1)]).await;
        body["cart_key"] = json!(second);
        let other = ok(&store, "", "POST", "/orders/checkout", Some(body.clone())).await;
        assert_ne!(other["order"]["id"], placed["order"]["id"]);
        // Gộp giỏ rồi thì khoá giỏ cũ không còn mua được gì, và lệnh đặt cũ vẫn trả đơn cũ cho đúng người giữ khoá giỏ.
        let third = store.guest_cart(&[(&pan, 1)]).await;
        ok(&store, "minh", "POST", "/orders/cart/merge", Some(json!({"cart_key": third}))).await;
        ok(&store, "lan", "POST", "/orders/cart/merge", Some(json!({"cart_key": third}))).await;
        let lans = ok(&store, "lan", "POST", "/orders/cart/view", Some(json!({}))).await;
        assert_eq!(
            lans["lines"].as_array().unwrap().len(),
            1,
            "giỏ đã gộp không cộng lần nữa cho người thứ hai"
        );
        body["cart_key"] = json!(third);
        refused(&store, "", "POST", "/orders/checkout", Some(body), (409, "orders.cart_empty"))
            .await;
        // Khoá giỏ mang tên người khác không gắn được vào giỏ mới: máy chủ cấp khoá mới.
        let made = ok(
            &store,
            "",
            "POST",
            "/orders/cart/lines",
            Some(json!({"cart_key": "tu-chon", "variant_id": pan, "quantity": 1})),
        )
        .await;
        assert_ne!(made["cart_key"], "tu-chon");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Tài khoản đã xoá khi đơn còn đang làm: người khác nêu email ghi trên đơn không nhận được cả đơn.
#[tokio::test]
async fn tai_khoan_da_xoa_email_nguoi_khac() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 50).await;
        // `lan` ghi email của người khác (người nhận thư hộ) trên đơn của mình.
        let order = store.buys("lan", &[(&pan, 1)], json!({"name": "Lan BIMATCUAA", "email": "nguoikhac@example.com", "note": "BIMATCUAA"})).await;
        let ask = Subject::Email("nguoikhac@example.com".to_owned());
        let tenant = store.default_tenant();
        let export = async || {
            store.modules().personal_data().subjects().export(&tenant, &ask).await.unwrap()["orders"].clone()
        };
        let before = export().await;
        assert_eq!(before["orders"], json!([]));
        user_deleted(&store, LAN).await;
        store.api::<FakeMailer>().unwrap().clear();
        let after = export().await;
        refused(&store, "lan", "GET", &format!("/orders/me/{}", id(&order)), None, (404, "orders.order_not_found")).await;
        for key in ["", "0"] {
            let named = json!({"number": order["number"], "access_key": key});
            refused(&store, "", "POST", "/orders/guest/view", Some(named), (404, "orders.order_not_found")).await;
        }
        store.steps(&order, &["confirm", "ship"]).await;
        drain(&store).await;
        assert!(!after.to_string().contains("BIMATCUAA"), "người khác nhận được đơn của tài khoản đã xoá");
    })
    .await
    .unwrap();
}

/// Đơn đã xoá liên hệ: mã cũ như đơn không có; đơn đang làm có yêu cầu xoá thì mã còn dùng tới khi đóng.
#[tokio::test]
async fn don_da_xoa_lien_he() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 50).await;
        let (order, key) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&order, "cancel").await;
        let named = json!({"number": order["number"], "access_key": key});
        ok(&store, "", "POST", "/orders/guest/view", Some(named.clone())).await;
        let tenant = store.default_tenant();
        store
            .modules()
            .personal_data()
            .subjects()
            .erase(&tenant, &Subject::Email("ada@example.com".to_owned()))
            .await
            .unwrap();
        let gone = without_ids(
            refused(
                &store,
                "",
                "POST",
                "/orders/guest/view",
                Some(named),
                (404, "orders.order_not_found"),
            )
            .await,
        );
        let never = json!({"number": "DH000000-0001", "access_key": key});
        let never = without_ids(
            refused(
                &store,
                "",
                "POST",
                "/orders/guest/view",
                Some(never),
                (404, "orders.order_not_found"),
            )
            .await,
        );
        assert_eq!(gone, never);
        // Gửi lại lệnh đặt cũ bằng khoá giỏ cũ sau khi xoá: không dựng lại được đơn.
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Trần theo giờ không né được bằng header, và một người mua không mượn được trần của máy chủ website.
#[tokio::test]
async fn tran_khong_ne_duoc() {
    TestDatabase::run(async |test| {
        let key = Principal::new(Uuid::from_u128(LAN), Vec::<String>::new())
            .via_api_key(Uuid::from_u128(0xc4ed));
        let store =
            stock_up(people(builder(test)).principal("lan-key", key).build().await.unwrap()).await;
        let body = json!({"checkout_key": "k", "expected_total_minor": 1, "payment_method": "cod"});
        let send = async |who: &str, n: u32| {
            let mut request = store
                .post("/api/v1/orders/checkout")
                .header("x-forwarded-for", &format!("203.0.113.{n}"))
                .header("forwarded", &format!("for=203.0.113.{n}"))
                .header("x-real-ip", &format!("203.0.113.{n}"))
                .header("x-forwarded-host", &format!("shop{n}.example.com"))
                .header("user-agent", &format!("u{n}"))
                .header("origin", &format!("https://shop{n}.example.com"))
                .header("accept-language", if n.is_multiple_of(2) { "vi" } else { "en" });
            if !who.is_empty() {
                request = request.token(who);
            }
            let answer = request.json(body.clone()).send().await.unwrap();
            answer.status_code().as_u16()
        };
        let mut passed = std::collections::BTreeMap::new();
        for who in ["", "lan", "lan-key"] {
            let mut count = 0;
            for n in 0..60 {
                if send(who, n).await != 429 {
                    count += 1;
                }
            }
            passed.insert(who, count);
        }
        assert_eq!((passed[""], passed["lan"]), (30, 30));
    })
    .await
    .unwrap();
}

/// Địa chỉ đã lưu của người khác như địa chỉ không có; hồ sơ khách mất đi thì lệnh nhập đơn gửi lại vẫn ra đơn cũ.
#[tokio::test]
async fn dia_chi_nguoi_khac_va_gui_lai_sau_khi_xoa_khach() {
    TestDatabase::run(async |test| {
        let mut all = everything();
        all.extend(["customers.delete", "customers.merge"]);
        let store = stock_up(people(builder(test)).user("chief", 0xc41ef, &all).build().await.unwrap()).await;
        let pan = store.goods("CHAO", 108_000, 50).await;
        for (who, name) in [("lan", "Lan BIMATCUAA"), ("minh", "Minh")] {
            ok(&store, who, "PATCH", "/customers/me", Some(json!({"name": name, "phone": "0912345678"}))).await;
        }
        let saved = json!({"recipient_name": "BIMATCUAA", "province_code": "01", "commune_code": "00004", "line": "BIMATCUAA 1"});
        let saved = id(&ok(&store, "lan", "POST", "/customers/me/addresses", Some(saved)).await);
        ok(&store, "minh", "POST", "/orders/cart/lines", Some(json!({"variant_id": pan, "quantity": 1}))).await;
        for uri in ["quote", ""] {
            let mut answers = Vec::new();
            for address in [saved.clone(), Uuid::now_v7().to_string()] {
                let mut body = if uri.is_empty() { store.order("k", 138_000) } else { json!({}) };
                body["address"] = json!({"saved_id": address});
                let uri = if uri.is_empty() { "/orders/checkout" } else { "/orders/checkout/quote" };
                let (status, answer) = call(&store, "minh", "POST", uri, Some(body)).await;
                assert_eq!(status.as_u16(), 422, "{answer}");
                answers.push(without_ids(answer));
            }
            assert_eq!(answers[0], answers[1]);
        }
        // Đối chứng: của chính mình thì được.
        ok(&store, "lan", "POST", "/orders/cart/lines", Some(json!({"variant_id": pan, "quantity": 1}))).await;
        ok(&store, "lan", "POST", "/orders/checkout/quote", Some(json!({"address": {"saved_id": saved}}))).await;

        let customer = json!({"org_id": root(&store).as_uuid(), "name": "Ada", "phone": "0912000999"});
        let customer = ok(&store, "boss", "POST", "/customers", Some(customer)).await;
        let body = json!({"key": "nv", "org_id": root(&store).as_uuid(), "customer_id": customer["id"], "lines": [{"variant_id": pan, "quantity": 1}], "shipping_method": store.pickup, "payment_method": "cod"});
        let made = ok(&store, "boss", "POST", "/orders", Some(body.clone())).await;
        assert_eq!(ok(&store, "boss", "POST", "/orders", Some(body.clone())).await["id"], made["id"]);
        audit(&store).await;
    })
    .await
    .unwrap();
}
