//! Thanh toán qua cổng: kết quả báo nhiều lần vẫn ghi một, số tiền ghi đúng số thật, hoàn qua cổng không bao giờ hai lần.

use std::sync::atomic::Ordering;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;

use super::plugs::{Fakes, plugged};
use super::*;
use crate::api::{Orders, PaymentOutcome, PaymentResult};

async fn reports(
    store: &Store,
    payment: Uuid,
    reference: &str,
    outcome: PaymentOutcome,
) -> Result<(), Error> {
    let orders = store.api::<dyn Orders>().unwrap();
    let result = PaymentResult::new(payment, reference, outcome);
    orders.payment_result(&store.default_tenant(), "fakepay", result).await
}

fn paid(amount_minor: i64) -> PaymentOutcome {
    PaymentOutcome::Paid { amount_minor, currency: Currency::VND }
}

async fn online(store: &Store, variant: &str) -> Value {
    let change = json!({"payment_method": "fakepay", "shipping_method": "nhanh"});
    store.buys("lan", &[(variant, 1)], change).await
}

async fn opens(store: &Store, fakes: &Fakes, order: &Value) -> Uuid {
    let uri = format!("/orders/me/{}/pay", id(order));
    let start = ok(store, "lan", "POST", &uri, Some(json!({}))).await;
    let (payment, _) = *fakes.gateway.started.lock().unwrap().last().unwrap();
    assert_eq!(start["url"], json!(format!("https://pay.example.com/{payment}")));
    payment
}

#[tokio::test]
async fn ket_qua_bao_nhieu_lan() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let payment = opens(&store, &fakes, &order).await;
        // Bấm trả tiền lần nữa: cùng một lần trả tiền ở đối tác.
        assert_eq!(opens(&store, &fakes, &order).await, payment);
        for _ in 0..3 {
            reports(&store, payment, "TX1", paid(115_000)).await.unwrap();
        }
        // Tin "hỏng" tới sau không xoá tiền đã nhận.
        reports(&store, payment, "TX1", PaymentOutcome::Failed).await.unwrap();
        let seen = store.seen(&order).await;
        assert_eq!(
            (&seen["payment_status"], minor(&seen["amounts"], "paid_minor")),
            (&json!("paid"), 115_000)
        );
        assert_eq!(seen["payments"].as_array().unwrap().len(), 1);
        assert_eq!(seen["expires_at"], Value::Null, "đã trả tiền thì không tự huỷ");
        // Cùng mã giao dịch mà số tiền khác, hay cho đơn khác.
        let error = reports(&store, payment, "TX1", paid(1)).await.unwrap_err();
        assert_eq!(error.code(), "orders.payment_conflict");
        let other = online(&store, &pan).await;
        let other = opens(&store, &fakes, &other).await;
        let error = reports(&store, other, "TX1", paid(115_000)).await.unwrap_err();
        assert_eq!(error.code(), "orders.payment_conflict");
        let unknown = reports(&store, Uuid::now_v7(), "TX2", paid(1)).await.unwrap_err();
        assert_eq!(unknown.code(), "orders.payment_not_found");
        // Đã trả đủ thì không mở thêm lần trả tiền nào.
        let uri = format!("/orders/me/{}/pay", id(&order));
        refused(&store, "lan", "POST", &uri, Some(json!({})), (409, "orders.wrong_status")).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Trả hai lần, trả thiếu, trả cho đơn đã huỷ: tiền thật nên ghi hết, phần không thuộc về cửa hàng thành tiền phải hoàn.
#[tokio::test]
async fn tien_that_luon_duoc_ghi() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let twice = online(&store, &pan).await;
        let payment = opens(&store, &fakes, &twice).await;
        reports(&store, payment, "A1", paid(115_000)).await.unwrap();
        reports(&store, payment, "A2", paid(115_000)).await.unwrap();
        assert_eq!(minor(&store.seen(&twice).await["amounts"], "refund_due_minor"), 115_000);

        let less = online(&store, &pan).await;
        let payment = opens(&store, &fakes, &less).await;
        reports(&store, payment, "B1", paid(100_000)).await.unwrap();
        let seen = store.seen(&less).await;
        assert_eq!(
            (&seen["payment_status"], minor(&seen["amounts"], "due_minor")),
            (&json!("partially_paid"), 15_000)
        );

        let gone = online(&store, &pan).await;
        let payment = opens(&store, &fakes, &gone).await;
        store.step(&gone, "cancel").await;
        assert_eq!(store.seen(&gone).await["payments"][0]["status"], "cancelled");
        reports(&store, payment, "C1", paid(115_000)).await.unwrap();
        let seen = store.seen(&gone).await;
        assert_eq!(
            (&seen["status"], &seen["payments"][0]["status"]),
            (&json!("cancelled"), &json!("succeeded"))
        );
        assert_eq!(minor(&seen["amounts"], "refund_due_minor"), 115_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hoàn qua cổng: đứt giữa chừng thì hỏi lại bằng đúng ID cũ; bị từ chối thì số đó lại hoàn được bằng cách khác.
#[tokio::test]
async fn hoan_qua_cong() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let payment = opens(&store, &fakes, &order).await;
        reports(&store, payment, "TX1", paid(115_000)).await.unwrap();
        store.step(&order, "cancel").await;
        let uri = format!("/orders/{}/refunds", id(&order));
        let ask = |key: &str, amount: i64| {
            Some(json!({"key": key, "amount_minor": amount, "payment_id": payment}))
        };
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let waiting = ok(&store, "boss", "POST", &uri, ask("1", 100_000)).await;
        assert_eq!(waiting["status"], "pending");
        // Đang chờ thì số đó đã giữ chỗ: không hoàn quá được.
        let expected = (409, "orders.more_than_refundable");
        refused(&store, "boss", "POST", &uri, ask("2", 15_001), expected).await;
        pass(&store, Duration::from_mins(20)).await;
        let calls = fakes.gateway.refunded.lock().unwrap().clone();
        let refund = uuid(&id(&waiting));
        assert_eq!(calls, vec![(refund, 100_000, "TX1".to_owned()); 2]);
        assert_eq!(store.seen(&order).await["payments"][1]["status"], "succeeded");
        fakes.gateway.refuses.store(true, Ordering::SeqCst);
        let refused_one = ok(&store, "boss", "POST", &uri, ask("3", 15_000)).await;
        assert_eq!(refused_one["status"], "failed");
        assert_eq!(minor(&store.seen(&order).await["amounts"], "refund_due_minor"), 15_000);
        let by_hand = json!({"key": "4", "method": "cod", "amount_minor": 15_000});
        ok(&store, "boss", "POST", &uri, Some(by_hand)).await;
        assert_eq!(store.seen(&order).await["payment_status"], "refunded");
        audit(&store).await;
    })
    .await
    .unwrap();
}
