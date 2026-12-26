//! Phản ví dụ của lượt kiểm độc lập thứ ba: ngày giao, số giao dịch, khoản hoàn qua cổng.

use std::sync::atomic::Ordering;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;

use super::plugs::{Fakes, plugged};
use super::*;
use crate::api::{Orders, PaymentOutcome, PaymentResult, RefundOutcome};

macro_rules! force {
    ($store:expr, $order:expr, $($column:ident = $value:expr),+ $(,)?) => {{
        let tenant = $store.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let update = write.update::<Order>().filter(Order::ID.eq(uuid(&id($order))));
        let update = update$(.set(Order::$column, $value))+;
        assert_eq!(update.exec().await.unwrap(), 1);
        write.commit().await.unwrap();
    }};
}

pub(super) async fn row(store: &Store, order: &Value) -> Order {
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    read.find::<Order>().filter(Order::ID.eq(uuid(&id(order)))).one().await.unwrap().unwrap()
}

pub(super) async fn paid_by_gateway(
    store: &Store,
    fakes: &Fakes,
    order: &Value,
    reference: &str,
) -> (Uuid, i64) {
    ok(store, "lan", "POST", &format!("/orders/me/{}/pay", id(order)), Some(json!({}))).await;
    let (payment, amount) = *fakes.gateway.started.lock().unwrap().last().unwrap();
    reports(store, payment, reference, amount).await.unwrap();
    (payment, amount)
}

pub(super) async fn reports(
    store: &Store,
    payment: Uuid,
    reference: &str,
    amount: i64,
) -> Result<(), Error> {
    let outcome = PaymentOutcome::Paid { amount_minor: amount, currency: Currency::VND };
    let orders = store.api::<dyn Orders>().unwrap();
    orders
        .payment_result(
            &store.default_tenant(),
            "fakepay",
            PaymentResult::new(payment, reference, outcome),
        )
        .await
}

pub(super) async fn online(store: &Store, variant: &str) -> Value {
    store
        .buys(
            "lan",
            &[(variant, 1)],
            json!({"payment_method": "fakepay", "shipping_method": "nhanh"}),
        )
        .await
}

pub(super) fn pay(key: &str, method: &str, amount: i64, reference: Option<&str>) -> Value {
    json!({"key": key, "method": method, "amount_minor": amount, "reference": reference})
}

/// Trait: báo lại CÙNG một thời điểm, có phần nano giây.
#[tokio::test]
async fn trait_bao_lai_nano() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.clock().set(at("2026-12-30T03:00:00Z"));
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.steps(&order, &["confirm", "ship"]).await;
        store.clock().set(at("2027-01-02T02:00:00Z"));
        let orders = store.api::<dyn Orders>().unwrap();
        let moment =
            Timestamp::from_unix(at("2026-12-31T08:30:00Z").as_unix_seconds(), 123_456_789)
                .unwrap();
        let mut told = Vec::new();
        for _ in 0..2 {
            let answer = orders
                .delivered(
                    &store.default_tenant(),
                    Actor::system(),
                    uuid(&id(&order)),
                    Some(moment),
                )
                .await;
            told.push(answer.map_err(|error| error.code().to_owned()));
        }
        assert_eq!(told, [Ok(()), Ok(())]);
    })
    .await
    .unwrap();
}

/// REST: cùng thời điểm viết ba kiểu múi giờ, bảy chữ số lẻ; qua database vẫn là "như cũ".
#[tokio::test]
async fn rest_mui_gio_va_so_le() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.clock().set(at("2026-12-30T03:00:00.123456Z"));
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.steps(&order, &["confirm", "ship"]).await;
        store.clock().set(at("2027-01-02T02:00:00Z"));
        let uri = format!("/orders/{}/deliver", id(&order));
        for same in [
            "2026-12-31T23:59:59.9999999+07:00",
            "2026-12-31T16:59:59.999999Z",
            "2027-01-01T01:59:59.99999949+09:00",
            "2026-12-31T08:59:59.999999-08:00",
        ] {
            let (status, answer) =
                call(&store, "boss", "POST", &uri, Some(json!({"delivered_at": same}))).await;
            assert_eq!(status.as_u16(), 200, "{same} {answer}");
        }
        for wrong in ["2026-12-31", "2026-12-31T23:59:59", "", "9999-12-31T00:00:00Z"] {
            let (status, answer) =
                call(&store, "boss", "POST", &uri, Some(json!({"delivered_at": wrong}))).await;
            assert!((400..500).contains(&status.as_u16()), "{wrong}: {status} {answer}");
        }
        let seen = store.seen(&order).await;
        assert_eq!(
            (&seen["amounts"]["taxed_on"], minor(&seen["amounts"], "tax_minor")),
            (&json!("2026-12-31"), 10_222)
        );
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Bấm "giao cho vận chuyển" 23:50 ngày 31/12, máy chết giữa hai nửa, job làm nốt sau nửa đêm: người mua nhận hàng lúc 23:58 ngày 31/12 thì phải ghi được (8%).
#[tokio::test]
async fn dut_giua_buoc_giao_roi_ghi_ngay_that() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.clock().set(at("2026-12-31T16:50:00Z"));
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&order, "confirm").await;
        // Đúng thứ nửa đầu của lệnh giao ghi.
        force!(
            store,
            &order,
            STOCK = stock::TO_COMMIT.to_owned(),
            STOCK_AT = at("2026-12-31T16:50:00Z"),
            CARRIER = Some("Xe Nhanh".to_owned())
        );
        pass(&store, Duration::from_mins(20)).await;
        let seen = store.seen(&order).await;
        assert_eq!(seen["status"], "shipped");
        let uri = format!("/orders/{}/deliver", id(&order));
        let (status, answer) = call(
            &store,
            "boss",
            "POST",
            &uri,
            Some(json!({"delivered_at": "2026-12-31T16:58:00Z"})),
        )
        .await;
        assert_eq!(status.as_u16(), 200, "{answer}");
    })
    .await
    .unwrap();
}

/// Người mua chuyển đủ 138.000 theo tổng đã thấy; cửa hàng giảm 20.000 trước khi ghi: tiền thật tới 138.000 phải ghi được.
#[tokio::test]
async fn giam_gia_roi_tien_that_toi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        let less = json!({"discount": {"amount_minor": 20_000, "label": "Bớt"}});
        ok(&store, "boss", "POST", &format!("/orders/{}/lower-price", id(&order)), Some(less))
            .await;
        let uri = format!("/orders/{}/payments", id(&order));
        let (status, answer) = call(
            &store,
            "boss",
            "POST",
            &uri,
            Some(pay("1", "bank_transfer", 138_000, Some("FT1"))),
        )
        .await;
        assert_eq!(status.as_u16(), 200, "{answer}");
        // Phần thừa thành tiền phải hoàn.
        assert_eq!(minor(&store.seen(&order).await["amounts"], "refund_due_minor"), 20_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// "The same number is never recorded twice for an order."
#[tokio::test]
async fn mot_so_giao_dich_viet_khac_di() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 90).await;
        let mut twice = Vec::new();
        for (name, method, second) in [
            ("chữ thường", "bank_transfer", "ft26361abc"),
            ("khoảng trắng giữa", "bank_transfer", "FT26361 ABC"),
            ("khoảng trắng đầu", "bank_transfer", "  FT26361ABC "),
            ("cách trả khác", "cod", "FT26361ABC"),
        ] {
            let (order, _) =
                store.guest_buys(&[(&pan, 3)], json!({"payment_method": "bank_transfer"})).await;
            let uri = format!("/orders/{}/payments", id(&order));
            ok(
                &store,
                "boss",
                "POST",
                &uri,
                Some(pay("1", "bank_transfer", 100_000, Some("FT26361ABC"))),
            )
            .await;
            ok(&store, "boss", "POST", &uri, Some(pay("2", method, 100_000, Some(second)))).await;
            let paid = row(&store, &order).await.paid_minor;
            if paid != 100_000 {
                twice.push(name);
            }
        }
        audit(&store).await;
        assert_eq!(twice, Vec::<&str>::new());
    })
    .await
    .unwrap();
}

/// Nhân viên thấy tiền về ngân hàng nên ghi tay, cổng báo cùng số giao dịch đó (cả hai chiều).
#[tokio::test]
async fn nhan_vien_va_cong_ghi_cung_mot_lan_chuyen() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let mut wrong = Vec::new();
        // (a) tay trước, cổng sau.
        let order = online(&store, &pan).await;
        ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({}))).await;
        let (payment, amount) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        let uri = format!("/orders/{}/payments", id(&order));
        ok(&store, "boss", "POST", &uri, Some(pay("1", "bank_transfer", amount, Some("FT777"))))
            .await;
        for _ in 0..2 {
            reports(&store, payment, "FT777", amount).await.unwrap();
        }
        let after = row(&store, &order).await;
        let due = minor(&store.seen(&order).await["amounts"], "refund_due_minor");
        if after.paid_minor != amount {
            wrong.push(("tay rồi cổng", due));
        }
        // (b) cổng trước (trả một phần), tay sau.
        let order = online(&store, &pan).await;
        ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({}))).await;
        let (payment, _) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        reports(&store, payment, "FT778", 50_000).await.unwrap();
        let uri = format!("/orders/{}/payments", id(&order));
        ok(&store, "boss", "POST", &uri, Some(pay("1", "bank_transfer", 50_000, Some("FT778"))))
            .await;
        let after = row(&store, &order).await;
        if after.paid_minor != 50_000 {
            wrong.push(("cổng rồi tay", after.paid_minor));
        }
        audit(&store).await;
        assert_eq!(wrong, []);
    })
    .await
    .unwrap();
}

/// Hoàn tay: cùng số giao dịch ngân hàng hai khoá; cùng khoá mà đổi số giao dịch / cách trả / lần trả hàng.
#[tokio::test]
async fn hoan_tay_cung_so_giao_dich() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let mut wrong = Vec::new();
        let (order, _) =
            store.guest_buys(&[(&pan, 2)], json!({"payment_method": "bank_transfer"})).await;
        store.pays(&order, 246_000).await;
        store.step(&order, "cancel").await;
        let uri = format!("/orders/{}/refunds", id(&order));
        // Hai nhân viên cùng thấy một lệnh chuyển trả 100.000 số FT9.
        for key in ["a", "b"] {
            ok(&store, "boss", "POST", &uri, Some(pay(key, "bank_transfer", 100_000, Some("FT9"))))
                .await;
        }
        let refunded = row(&store, &order).await.refunded_minor;
        if refunded != 100_000 {
            wrong.push(format!("một lần chuyển trả ghi thành {refunded}"));
        }
        // Cùng khoá, số khác: một lần chuyển trả khác, bị nuốt lặng lẽ?
        let (status, answer) =
            call(&store, "boss", "POST", &uri, Some(pay("a", "cod", 100_000, None))).await;
        if status.as_u16() == 200 && answer["data"]["method"] != "cod" {
            wrong.push("cùng khoá, lệnh khác: 200 với khoản cũ".to_owned());
        }
        audit(&store).await;
        assert_eq!(wrong, Vec::<String>::new());
    })
    .await
    .unwrap();
}

pub(super) async fn refund_told(
    store: &Store,
    refund: &str,
    outcome: RefundOutcome,
) -> Result<(), Error> {
    let orders = store.api::<dyn Orders>().unwrap();
    orders.refund_result(&store.default_tenant(), "fakepay", uuid(refund), outcome).await
}

/// Khoản hoàn qua cổng còn chờ thì đơn đóng được; đối tác từ chối sau đó: đơn đã đóng mà còn nợ người mua.
#[tokio::test]
async fn dong_don_khi_khoan_hoan_con_cho() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let (payment, amount) = paid_by_gateway(&store, &fakes, &order, "T1").await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let part = store.seen(&order).await["lines"][0]["parts"][0]["id"].clone();
        let body = json!({"order_id": id(&order), "key": "1", "reason": "damaged", "lines": [{"part_id": part, "quantity": 1}]});
        let back = ok(&store, "boss", "POST", "/orders/returns", Some(body)).await;
        ok(&store, "boss", "POST", &format!("/orders/returns/{}/receive", id(&back)), Some(json!({"refund_shipping": true}))).await;
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let body = json!({"key": "1", "amount_minor": amount, "payment_id": payment});
        let refund = ok(&store, "boss", "POST", &format!("/orders/{}/refunds", id(&order)), Some(body)).await;
        assert_eq!(refund["status"], "pending");
        refused(&store, "boss", "POST", &format!("/orders/{}/complete", id(&order)), None, (409, "orders.refund_due")).await;
        refund_told(&store, &id(&refund), RefundOutcome::Refused).await.unwrap();
        let seen = store.seen(&order).await;
        assert_eq!((&seen["status"], minor(&seen["amounts"], "refund_due_minor")), (&json!("delivered"), amount));
        audit(&store).await;
    }).await.unwrap();
}

/// Hạn 30 ngày phải hoàn (refund_by) không được dời vì đối tác từ chối giữa chừng.
#[tokio::test]
async fn han_hoan_tien_khong_doi_vi_doi_tac_tu_choi() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let (payment, amount) = paid_by_gateway(&store, &fakes, &order, "T1").await;
        store.step(&order, "cancel").await;
        let first = store.seen(&order).await["refund_by"].clone();
        store.clock().advance(Duration::from_days(20));
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let body = json!({"key": "1", "amount_minor": amount, "payment_id": payment});
        let refund =
            ok(&store, "boss", "POST", &format!("/orders/{}/refunds", id(&order)), Some(body))
                .await;
        let pending = store.seen(&order).await["refund_by"].clone();
        store.clock().advance(Duration::from_days(5));
        refund_told(&store, &id(&refund), RefundOutcome::Refused).await.unwrap();
        let later = store.seen(&order).await["refund_by"].clone();
        assert_eq!((&first, &first), (&pending, &later));
    })
    .await
    .unwrap();
}

/// Cổng không bao giờ trả lời được nữa: nhân viên tra ở đối tác rồi ghi kết quả, từ đó hoàn cách khác được.
#[tokio::test]
async fn cong_chet_thi_tien_hoan_ket() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let (payment, amount) = paid_by_gateway(&store, &fakes, &order, "T1").await;
        store.step(&order, "cancel").await;
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let uri = format!("/orders/{}/refunds", id(&order));
        let refund = ok(
            &store,
            "boss",
            "POST",
            &uri,
            Some(json!({"key": "1", "amount_minor": amount, "payment_id": payment})),
        )
        .await;
        store.clock().advance(Duration::from_days(40));
        // Khoản đang chờ giữ chỗ số tiền: hoàn cách khác thì phải nói kết quả của nó trước. Đơn vẫn nằm trong danh sách phải hoàn.
        let by_hand = json!({"key": "2", "amount_minor": amount, "method": "cod"});
        refused(
            &store,
            "boss",
            "POST",
            &uri,
            Some(by_hand.clone()),
            (409, "orders.more_than_refundable"),
        )
        .await;
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "refunding_minor"), amount);
        let (_, waiting) = call(&store, "boss", "GET", "/orders?refund_waiting=true", None).await;
        assert_eq!(waiting["data"].as_array().unwrap().len(), 1);
        let settle = format!("{uri}/{}/settle", id(&refund));
        refused(
            &store,
            "clerk",
            "POST",
            &settle,
            Some(json!({"refunded": false})),
            (403, "permission_denied"),
        )
        .await;
        let (status, answer) =
            call(&store, "boss", "POST", &settle, Some(json!({"refunded": true}))).await;
        assert_eq!(
            (status.as_u16(), problems(&answer)),
            (422, vec!["reference:required".to_owned()])
        );
        for _ in 0..2 {
            let row = ok(
                &store,
                "boss",
                "POST",
                &settle,
                Some(json!({"refunded": false, "note": "Cổng đã gỡ"})),
            )
            .await;
            assert_eq!((&row["status"], &row["note"]), (&json!("failed"), &json!("Cổng đã gỡ")));
        }
        audit(&store).await;
        ok(&store, "boss", "POST", &uri, Some(by_hand)).await;
        // Đối tác rốt cuộc vẫn trả: người mua nhận hai lần, sổ không giấu điều đó.
        let error =
            refund_told(&store, &id(&refund), RefundOutcome::Refunded { reference: "R".into() })
                .await
                .unwrap_err();
        assert_eq!(error.code(), "orders.payment_conflict");
        let done = json!({"refunded": true, "reference": "R"});
        refused(&store, "boss", "POST", &settle, Some(done), (409, "orders.payment_conflict"))
            .await;
        assert_eq!(row(&store, &order).await.refund_since, None);
        audit(&store).await;
    })
    .await
    .unwrap();
}
