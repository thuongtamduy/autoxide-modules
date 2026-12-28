//! Những chỗ lần kiểm độc lập thứ tư đã phá: ngày của một việc, nợ lẻ qua nhiều đơn, hạn của điểm trả tiền muộn và của điểm quay về.

use super::*;
use crate::entity::Customer;
use crate::loyalty::book::{Book, Note};
use crate::loyalty::plan::redeem;
use autoxide_kernel::event::Actor;
use autoxide_notifications::api::Notification;

async fn first_rules(test: &TestDatabase, change: Value) -> Club {
    let club = open(test).await;
    ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(change))).await;
    club
}

async fn next_rules(club: &Club, day: &str, change: Value) {
    let mut body = rules(change);
    body["starts_on"] = json!(day);
    ok(club, "POST", "/loyalty/versions", "boss", Some(body)).await;
    club.morning_of(day).await;
}

/// Lệnh lấy ngày lúc 30/9, chờ khoá, rồi ghi lúc đã sang 1/10: điểm hết hạn 30/9 đã được dùng đúng hạn. Lần tính lại sau đó phải nghĩ như vậy.
#[tokio::test]
async fn ghi_qua_nua_dem_cua_ngay_het_han() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"tiers": [], "expiry_months": 1})).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 100).await;
        club.clock().set(at("2026-09-05T03:00:00Z"));
        club.buys(ada, 1_000_000).await;
        let other = club.buys(ada, 10_000).await;
        assert_eq!(club.points(ada).await, 201);

        let last = Date::new(2026, 9, 30).unwrap();
        club.clock().set(at("2026-09-30T17:00:00.001Z"));
        assert!(club.day() > last);
        let write = club.here.db().begin_write().await.unwrap();
        let find = write.find::<Customer>().filter(Customer::ID.eq(ada));
        assert!(find.for_update().one().await.unwrap().is_some());
        let actor = Actor::system();
        let book = Book::open(&write, &club.here, &actor, ada, last).await.unwrap();
        let mut book = book.unwrap();
        let plan = redeem(&book.purse.held, "VND", last, 100, i64::MAX);
        book.take(kind::ADJUST, &plan, &Note::default());
        book.close().await.unwrap();
        write.commit().await.unwrap();

        assert_eq!(club.points(ada).await, 101);
        club.returns(other, 0).await;
        assert_eq!(club.points(ada).await, 100, "{:?}", ledger(&club, ada).await);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Đồng hồ máy chủ từng chạy trước rồi được chỉnh lại: giờ của các việc sau kẹt ở tương lai, nhưng ngày thì không.
#[tokio::test]
async fn dong_ho_tung_chay_truoc() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"tiers": [], "expiry_months": 1})).await;
        let ada = uuid(&customer(&club, "boss", json!({ "name": "Ada" })).await);
        club.clock().set(at("2026-10-02T03:00:00Z"));
        club.enrol(ada).await;
        club.clock().set(at(OPENING));
        club.buys(ada, 1_000_000).await;
        let small = club.buys(ada, 10_000).await;
        let order = club.places(ada, &[goods(100_000)], 50).await.unwrap();
        club.told(order).await;
        assert_eq!(club.points(ada).await, 51);
        club.returns(small, 0).await;
        assert_eq!(club.points(ada).await, 50, "{:?}", ledger(&club, ada).await);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// 1.000 điểm × 100 đ từ một đơn; quy tắc đổi thang, 1 điểm = 10.000 đ, và có 20 điểm loại mới. Tiêu 990 điểm cũ (99.000 đ) bằng `orders` đơn rồi trả đơn đầu: phải đòi 9 điểm loại mới.
async fn owes_after(test: &TestDatabase, orders: i64) {
    let club = first_rules(test, json!({"tiers": [], "expiry_months": 1})).await;
    let ada = club.member("Ada").await;
    let old = club.buys(ada, 10_000_000).await;
    let change = json!({"tiers": [], "point_value_minor": 10_000, "earn_per_minor": 1_000_000});
    next_rules(&club, "2026-09-01", change).await;
    club.buys(ada, 20_000_000).await;
    for _ in 0..orders {
        let order = club.places(ada, &[goods(400_000)], 990 / orders).await.unwrap();
        club.completes(order).await;
    }
    assert_eq!(club.points(ada).await, 30);
    club.returns(old, 0).await;
    club.audit().await;
    let seen = club.seen(ada).await;
    assert_eq!((&seen["points"], &seen["worth_minor"]), (&json!(11), &json!(110_000)), "{orders}");
    // Khoản đó có trong bản xuất dữ liệu của họ.
    let secrets = club.api::<autoxide_kernel::secret::SecretKey>();
    let data =
        crate::loyalty::people::whole(&club.here, ada, false, secrets.as_deref()).await.unwrap();
    let small = json!([{"amount_minor": 9_000, "currency": "VND"}]);
    assert_eq!((&data["owed_below_a_point"], &data["points"]), (&small, &json!(11)));
    // 9.000 đ lẻ không khoá điểm, không ăn vào điểm mới; món nợ sau mới tính tới nó.
    club.gives(ada, 5).await;
    let order = club.places(ada, &[goods(400_000)], 16).await.unwrap();
    club.told(order).await;
    assert_eq!(club.points(ada).await, 0);
    club.audit().await;
}

#[tokio::test]
async fn tieu_mot_don_roi_tra_no() {
    TestDatabase::run(async |test| owes_after(test, 1).await).await.unwrap();
}

#[tokio::test]
async fn tieu_nhieu_don_nho_van_phai_tra_no() {
    TestDatabase::run(async |test| owes_after(test, 10).await).await.unwrap();
}

/// Điểm có khi đơn đã hoàn tất VÀ trả đủ: hạn tính từ ngày đó, như thể lệ nói, không phải từ ngày hoàn tất.
#[tokio::test]
async fn tra_tien_muon_van_du_han() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"tiers": [], "expiry_months": 1})).await;
        for (paid_on, until) in [("2026-09-30", "2026-10-31"), ("2026-10-01", "2026-11-30")] {
            club.clock().set(at(OPENING));
            let ada = club.member("Ada").await;
            let order = club.places(ada, &[goods(1_000_000)], 0).await.unwrap();
            club.turns(order, |purchase| purchase.completed(Timestamp::now(), false)).await;
            assert_eq!(club.points(ada).await, 0);
            club.clock().set(at(&format!("{paid_on}T10:00:00Z")));
            club.turns(order, |mut purchase| {
                purchase.paid = true;
                purchase
            })
            .await;
            let rows = ok(&club, "GET", &format!("/{ada}/points"), "boss", None).await;
            assert_eq!((&rows[0]["points"], &rows[0]["expires_on"]), (&json!(100), &json!(until)));
        }
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Điểm quay về với hạn ngắn: dòng sổ nói hạn, và có một tin báo, dù ngày báo thường lệ của hạn đó đã qua. Điểm khác, hạn xa hơn, vẫn được báo riêng.
#[tokio::test]
async fn diem_quay_ve_thi_noi_han() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"tiers": [], "expiry_months": 1})).await;
        let lan = ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let lan = uuid(&text(&lan["id"]));
        club.enrol(lan).await;
        club.gives(lan, 100).await;
        // Còn 20 ngày lúc đặt; huỷ ngày 15/10 thì còn dùng được tới 4/11.
        club.clock().set(at("2026-09-10T03:00:00Z"));
        let order = club.places(lan, &[goods(1_000_000)], 100).await.unwrap();
        club.told(order).await;
        club.clock().set(at("2026-10-15T03:00:00Z"));
        club.cancels(order).await;
        club.gives(lan, 7).await;
        for day in ["2026-10-16", "2026-10-17", "2026-11-01", "2026-11-02", "2026-11-03"] {
            club.morning_of(day).await;
        }
        let rows = ok(&club, "GET", "/me/points?order=asc", "lan", None).await;
        let refund = rows.as_array().unwrap().iter().find(|row| row["kind"] == "refund").unwrap();
        assert_eq!((&refund["points"], &refund["expires_on"]), (&json!(100), &json!("2026-11-04")));
        let sent = club.api::<FakeNotifier>().unwrap().sent();
        let told = sent.into_iter().filter(|one| one.kind == "customers.points_expiring");
        let told: Vec<Value> = told.map(|one: Notification| one.params).collect();
        let expected = [
            json!({"points": 100, "day": "04/11/2026"}),
            json!({"points": 7, "day": "30/11/2026"}),
        ];
        assert_eq!(told, expected);
        club.audit().await;
    })
    .await
    .unwrap();
}
