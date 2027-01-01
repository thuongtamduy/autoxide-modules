//! Thông báo cho người mua và cho cửa hàng: đúng việc, đúng người, một lần, không có dữ liệu cá nhân.

use super::*;

async fn later(store: &Store) {
    store.app.clock().advance(Duration::from_mins(7));
    drain(store).await;
}

fn subjects(store: &Store) -> Vec<String> {
    let mailer = store.api::<FakeMailer>().unwrap();
    let sent = mailer.to("ada@example.com").into_iter().map(|mail| mail.subject).collect();
    mailer.clear();
    sent
}

fn kinds(store: &Store) -> Vec<String> {
    let notifier = store.api::<FakeNotifier>().unwrap();
    let sent = notifier.sent().into_iter().map(|one| one.kind.to_string());
    let mut own: Vec<String> = sent.filter(|kind| kind.starts_with("shipping.")).collect();
    own.sort();
    notifier.clear();
    own
}

#[tokio::test]
async fn tung_chang_duong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        later(&store).await;
        subjects(&store);
        kinds(&store);
        store.say(&parcel, json!({"status": "picked_up"})).await;
        later(&store).await;
        let seen = subjects(&store);
        assert_eq!(seen.len(), 1, "một tin cho lúc hàng đi, của orders: {seen:?}");
        store.say(&parcel, json!({"status": "in_transit"})).await;
        later(&store).await;
        assert_eq!(subjects(&store), ["Đơn DH261220-0001 đang được giao tới bạn"]);
        store.say(&parcel, json!({"status": "failed", "reason": "recipient_absent"})).await;
        later(&store).await;
        assert_eq!(subjects(&store), ["Đơn DH261220-0001 chưa giao được"]);
        assert_eq!(kinds(&store), ["shipping.delivery_failed"]);
        // Hụt lần nữa là tin khác; nhắc lại đúng lần đó thì không.
        store.say(&parcel, json!({"status": "failed", "reason": "recipient_absent"})).await;
        later(&store).await;
        assert_eq!(subjects(&store).len(), 1);
        store.say(&parcel, json!({"status": "delivered", "collected_minor": 100_000})).await;
        later(&store).await;
        let seen = subjects(&store);
        assert_eq!(seen.len(), 1, "một tin cho lúc giao, của orders: {seen:?}");
        assert!(
            kinds(&store).contains(&"shipping.cash_odd".to_owned()),
            "thu thiếu thì báo người đối soát"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn san_sang_toi_lay_va_hang_ve() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.pickup, &pan).await;
        later(&store).await;
        subjects(&store);
        kinds(&store);
        store.say(&parcel, json!({"status": "ready"})).await;
        later(&store).await;
        assert_eq!(subjects(&store), ["Đơn DH261220-0001 đã sẵn sàng để bạn tới lấy"]);

        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-21T08:00:00Z"));
        store.tells(json!([{"id": "1", "code": parcel["tracking_code"], "status": "returned", "at": "2026-12-21T07:00:00Z"}])).await;
        later(&store).await;
        assert_eq!(kinds(&store), ["shipping.parcel_back"]);
    })
    .await
    .unwrap();
}

/// Quá ngày đã hứa: người mua và cửa hàng được báo một lần, không báo mỗi ngày; kiện tới nơi rồi thì không báo.
#[tokio::test]
async fn hang_toi_muon() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        let (_, done) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "picked_up"})).await;
        store.say(&done, json!({"status": "delivered"})).await;
        pass(&store, Duration::from_days(2)).await;
        subjects(&store);
        kinds(&store);
        pass(&store, Duration::from_days(2)).await;
        assert_eq!(subjects(&store), ["Đơn DH261220-0001 tới muộn hơn dự kiến"]);
        assert_eq!(kinds(&store), ["shipping.parcel_overdue"]);
        pass(&store, Duration::from_days(2)).await;
        assert_eq!((subjects(&store).len(), kinds(&store).len()), (0, 0));
    })
    .await
    .unwrap();
}

/// Hãng quét kiện ở từng kho: người mua nghe "đang giao" một lần, kể cả khi thư không đi được. `mail` thật nhả khoá chống trùng của thư hỏng,
/// như `subjects` xoá sổ của bộ gửi giả ở đây, nên mỗi lần quét mà còn báo thì địa chỉ hỏng bị gửi mãi.
#[tokio::test]
async fn hang_quet_nhieu_kho_chi_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T12:00:00Z"));
        let code = &parcel["tracking_code"];
        let scan = |id: &str, hour: &str, status: &str| {
            let reason = (status == "failed").then_some("other");
            let at = format!("2026-12-20T{hour}:00:00Z");
            json!([{"id": id, "code": code, "status": status, "at": at, "reason": reason}])
        };
        store.tells(scan("1", "06", "in_transit")).await;
        later(&store).await;
        let coming = "Đơn DH261220-0001 đang được giao tới bạn".to_owned();
        assert!(subjects(&store).contains(&coming));
        for (id, hour) in [("2", "07"), ("3", "08")] {
            store.tells(scan(id, hour, "in_transit")).await;
            later(&store).await;
            assert_eq!(subjects(&store), Vec::<String>::new());
        }
        let seen = store.seen(&parcel).await;
        assert!(seen["status_at"].as_str().unwrap().starts_with("2026-12-20T08"), "{seen}");
        // Giao hụt rồi đi tiếp thì là chặng khác: báo lại.
        store.tells(scan("4", "09", "failed")).await;
        later(&store).await;
        assert_eq!(subjects(&store).len(), 1);
        store.tells(scan("5", "10", "in_transit")).await;
        later(&store).await;
        assert_eq!(subjects(&store), [coming]);
    })
    .await
    .unwrap();
}

/// Tin không mang tên, số điện thoại, địa chỉ; người mua có tài khoản thì nhận thông báo, không nhận thư riêng.
#[tokio::test]
async fn khong_lo_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.say(&parcel, json!({"status": "in_transit"})).await;
        store
            .say(
                &parcel,
                json!({"status": "failed", "reason": "wrong_address", "note": "GHICHUNOIBO"}),
            )
            .await;
        later(&store).await;
        let sent = store.api::<FakeNotifier>().unwrap().sent();
        let all: Vec<String> = sent.iter().map(|one| format!("{one:?}")).collect();
        let mails = store.api::<FakeMailer>().unwrap().sent();
        let all = format!(
            "{all:?}{:?}",
            mails.iter().map(|mail| format!("{}{}", mail.subject, mail.text)).collect::<Vec<_>>()
        );
        for secret in ["Trang Tien", "0912345678", "+84912345678", "GHICHUNOIBO"] {
            assert!(!all.contains(secret), "{secret}: {all}");
        }
    })
    .await
    .unwrap();
}
