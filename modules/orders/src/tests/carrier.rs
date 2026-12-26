//! Phần của hợp đồng dành cho module vận chuyển: lúc hàng rời cửa hàng, tiền thu hộ, đơn của người mua, tin cho người mua.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::mail::MailTemplate;
use autoxide_notifications::api::{
    Category, Channel, NotificationKind as Kind, NotificationTemplate,
};

use super::*;
use crate::api::{BuyerMessage, BuyerProof, CollectedCash, Orders, Parcel};

/// Loại tin của module khác, không phải của `orders`.
const TOLD_KEY: &str = "orders.test_told";
const MAIL_KEY: &str = "orders.test_mail";
const TOLD: Kind = Kind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(TOLD_KEY, "T", "Order {number}", "T"),
);
const MAIL: MailTemplate = MailTemplate::new(MAIL_KEY, "Order {number}", "About {number}");

fn code<T>(result: Result<T, Error>) -> String {
    result.err().map_or_else(String::new, |error| error.code().to_owned())
}

/// Hãng báo muộn: lúc hàng rời cửa hàng là lúc hãng lấy, nên ngày giao trước lúc ghi vẫn nhận, và thuế chốt theo ngày đó.
#[tokio::test]
async fn hang_bao_muon_thi_giu_luc_lay_hang_that() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (tenant, orders) = (store.default_tenant(), store.api::<dyn Orders>().unwrap());
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.clock().set(at("2026-12-30T03:00:00Z"));
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&order, "confirm").await;
        let id = uuid(&id(&order));
        store.clock().set(at("2027-01-02T02:00:00Z"));
        let parcel = Parcel::new(Some("Xe Nhanh"), Some("XN1")).left_at(at("2026-12-30T09:00:00Z"));
        for _ in 0..2 {
            orders.shipped(&tenant, Actor::system(), id, parcel).await.unwrap();
        }
        let info = orders.orders(&tenant, &[id]).await.unwrap().remove(0);
        assert_eq!(info.shipped_at, Some(at("2026-12-30T09:00:00Z")));
        assert_eq!((info.due_minor, info.pickup), (138_000, false));
        assert_eq!(info.shipping_code.as_deref(), Some(store.delivery.as_str()));
        assert_eq!(info.shipping_method, "Giao tiêu chuẩn");
        let received = Some(at("2026-12-31T08:00:00Z"));
        orders.delivered(&tenant, Actor::system(), id, received).await.unwrap();
        let seen = store.seen(&order).await;
        assert_eq!(seen["amounts"]["tax_rates"][0]["rate"], "8%");
        // Lúc không thể đúng thì kéo về lúc gần nhất có thể: không trước lúc đặt, không ở tương lai.
        for (said, kept) in [
            ("2020-01-01T00:00:00Z", "2027-01-02T02:00:00Z"),
            ("2030-01-01T00:00:00Z", "2027-01-02T02:00:00Z"),
        ] {
            let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
            store.step(&order, "confirm").await;
            let id = uuid(&super::id(&order));
            let parcel = Parcel::new(None, None).left_at(at(said));
            orders.shipped(&tenant, Actor::system(), id, parcel).await.unwrap();
            let info = orders.orders(&tenant, &[id]).await.unwrap().remove(0);
            assert_eq!(info.shipped_at, Some(at(kept)), "{said}");
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Kho không có hàng: đơn không đi, và lời khai của lần hỏng không dính sang lần sau.
#[tokio::test]
async fn giao_khong_duoc_thi_khong_giu_loi_khai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (tenant, orders) = (store.default_tenant(), store.api::<dyn Orders>().unwrap());
        let pan = store.goods("CHAO", 108_000, 1).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&order, "confirm").await;
        let row = uuid(&id(&order));
        // Kho nhả lần giữ sau lưng đơn, và món cuối bán cho người khác.
        let inventory = store.api::<dyn Inventory>().unwrap();
        for attempt in 1..=2 {
            let key = format!("{row}:{attempt}");
            let _ = inventory.release(&tenant, Actor::system(), HoldKey::new("orders", &key)).await;
        }
        store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.clock().advance(Duration::from_hours(5));
        let parcel = Parcel::new(None, None).left_at(store.clock().now() - Duration::from_hours(4));
        let refused = orders.shipped(&tenant, Actor::system(), row, parcel).await;
        assert_eq!(code(refused), "orders.not_enough_stock");
        let info = orders.orders(&tenant, &[row]).await.unwrap().remove(0);
        assert_eq!((info.status.as_str(), info.shipped_at), ("confirmed", None));
        store.receive(&pan, 1).await;
        store.step(&order, "hold-goods").await;
        let now = store.clock().now();
        store.clock().set(now);
        store.step(&order, "ship").await;
        let info = orders.orders(&tenant, &[row]).await.unwrap().remove(0);
        assert_eq!(info.shipped_at, Some(now));
        audit(&store).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tien_thu_ho_ghi_mot_lan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (tenant, orders) = (store.default_tenant(), store.api::<dyn Orders>().unwrap());
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let row = uuid(&id(&order));
        let send = async |key: &str, amount: i64, currency: Currency| {
            let cash = CollectedCash::new(key, amount, currency).with_note("Kiện 1");
            orders.collected(&tenant, Actor::system(), row, cash).await
        };
        let first = send("ship:1", 138_000, Currency::VND).await.unwrap();
        assert_eq!(send("ship:1", 138_000, Currency::VND).await.unwrap(), first);
        assert_eq!(code(send("ship:1", 137_000, Currency::VND).await), "orders.payment_conflict");
        assert_eq!(code(send("ship:2", 1, Currency::USD).await), "orders.payment_conflict");
        // Lần thu khác khi đã trả đủ: không cộng chồng.
        assert_eq!(code(send("ship:2", 138_000, Currency::VND).await), "orders.more_than_due");
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "paid_minor"), 138_000);
        assert_eq!(seen["payments"].as_array().unwrap().len(), 1);
        audit(&store).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn don_cua_nguoi_mua_chi_mo_cho_ho() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (tenant, orders) = (store.default_tenant(), store.api::<dyn Orders>().unwrap());
        let pan = store.goods("CHAO", 108_000, 9).await;
        let mine = store.buys("lan", &[(&pan, 1)], json!({})).await;
        let (guest, key) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let ask = async |proof: BuyerProof<'_>| {
            orders.order_of_buyer(&tenant, proof).await.map(|info| info.id)
        };
        let (own, other) = (uuid(&id(&mine)), uuid(&id(&guest)));
        let account = |user: u128, order_id: Uuid| BuyerProof::Account {
            user_id: Uuid::from_u128(user),
            order_id,
        };
        assert_eq!(ask(account(LAN, own)).await.unwrap(), own);
        let number = text(&guest["number"]);
        let named = BuyerProof::Key { number: &number, access_key: &key };
        assert_eq!(ask(named).await.unwrap(), other);
        let missing = "orders.order_not_found";
        for proof in [
            account(MINH, own),
            account(LAN, other),
            BuyerProof::Key { number: &number, access_key: "sai" },
            BuyerProof::Key { number: mine["number"].as_str().unwrap(), access_key: &key },
        ] {
            assert_eq!(code(ask(proof).await), missing);
        }
        assert!(!format!("{named:?}").contains(&key));
    })
    .await
    .unwrap();
}

/// Tin của module vận chuyển tới đúng người mua, theo đúng đường của họ; hàng người mua tự tới lấy thì không có tin "đang trên đường".
#[tokio::test]
async fn tin_toi_nguoi_mua() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (tenant, orders) = (store.default_tenant(), store.api::<dyn Orders>().unwrap());
        let notifier = store.api::<FakeNotifier>().unwrap();
        let mailer = store.api::<FakeMailer>().unwrap();
        notifier.declare(TOLD).unwrap();
        let pan = store.goods("CHAO", 108_000, 9).await;
        let mine = store.buys("lan", &[(&pan, 1)], json!({})).await;
        let change = json!({"shipping_method": store.pickup, "address": null});
        let (guest, _) = store.guest_buys(&[(&pan, 1)], change).await;
        for order in [&mine, &guest] {
            let message = BuyerMessage::new(TOLD, MAIL, "k1");
            orders.tell_buyer(&tenant, uuid(&id(order)), message).await.unwrap();
        }
        let sent: Vec<_> =
            notifier.sent().into_iter().filter(|one| one.kind == "orders.test_told").collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].recipient, Recipient::User(Uuid::from_u128(LAN)));
        let mails = mailer.to("ada@example.com");
        let number = text(&guest["number"]);
        assert!(mails.iter().any(|mail| mail.subject == format!("Order {number}")));
        store.steps(&guest, &["confirm", "ship", "deliver"]).await;
        drain(&store).await;
        let mails = mailer.to("ada@example.com");
        assert!(!mails.iter().any(|mail| mail.subject.contains("trên đường")));
        assert!(mails.iter().any(|mail| mail.subject.contains("đã giao")));
    })
    .await
    .unwrap();
}
