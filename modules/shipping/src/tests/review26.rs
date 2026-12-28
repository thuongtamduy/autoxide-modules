//! Hãng cấp lại một mã cho kiện khác của cùng tài khoản: giờ của chuyện trong tin nói nó là của kiện nào. Tin tới một địa chỉ đã tách nhiều lần, và tiền của mã không ai có.

use super::review14::{acme, next_code, packed, paid, rows, see, shop, split, turn};
use super::*;
use crate::api::CarrierUpdate;
use crate::entity::Parcel;
use crate::updates::{Voice, note, note_there};

pub(super) async fn now(app: &TestApp) -> Timestamp {
    app.clock().run(async { Timestamp::now() }).await
}

pub(super) fn cash_at(id: &str, code: &str, sum: i64, at: Timestamp) -> Value {
    json!([{"id": id, "code": code, "status": null, "at": at, "collected": sum}])
}

pub(super) async fn set_status(app: &TestApp, who: &str, parcel: &Value, status: &str) {
    let uri = format!("/shipping/parcels/{}/status", id(parcel));
    ok(app, who, "POST", &uri, Some(json!({"status": status}))).await;
    drain(app).await;
}

/// Hai kiện mang mã X1 của một tài khoản, kiện sau nhận mã 10 ngày sau kiện trước, mỗi kiện ở một nhánh đã tách (`north`, `far`).
struct Twice {
    app: TestApp,
    acme: TenantContext,
    hook: String,
    old_order: Value,
    new_order: Value,
    new: Value,
    /// Lúc kiện cũ được giao, và lúc kiện mới nhận mã.
    old_at: Timestamp,
    new_at: Timestamp,
}

impl Twice {
    /// `swap`: nhánh nào tách trước, vì khách được hỏi theo thứ tự tách. `last`: trạng thái cuối cùng ghi được của kiện cũ.
    async fn new(test: &TestDatabase, swap: bool, last: &str) -> Twice {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (first, second) = if swap { (&b, &a) } else { (&a, &b) };
        let (first_org, second_org) = if swap { (tree.b, tree.a) } else { (tree.a, tree.b) };
        next_code(&app, "X1");
        let (old_order, old) = packed(&app, "boss", first, None).await;
        app.clock().advance(Duration::from_hours(1));
        set_status(&app, "boss", &old, last).await;
        let old_at = now(&app).await;
        split(&app, "acme", first_org, "north", "spare").await;
        drain(&app).await;
        app.clock().advance(Duration::from_days(10));
        next_code(&app, "X1");
        let (new_order, new) = packed(&app, "boss", second, None).await;
        let new_at = now(&app).await;
        split(&app, "acme", second_org, "far", "spare2").await;
        drain(&app).await;
        assert_eq!(see(&app, "far", &new).await["tracking_code"], "X1");
        Twice { app, acme, hook, old_order, new_order, new, old_at, new_at }
    }

    async fn told(&self, id: &str, at: Timestamp) {
        let said = cash_at(id, "X1", 125_000, at);
        let (status, answer) = send(&self.app, &self.hook, self.acme.id(), &said).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
        pass(&self.app, Duration::from_mins(20)).await;
    }

    /// Tiền trên (đơn cũ, đơn mới).
    async fn paid(&self) -> (i64, i64) {
        let old = paid(&self.app, "north", &self.old_order).await;
        (old, paid(&self.app, "far", &self.new_order).await)
    }
}

/// Tiền của kiện cũ báo muộn, sau khi mã đã sang kiện mới: giờ của tin là trước khi kiện mới có mã, nên nó vào đơn cũ. Rồi tiền thật của kiện mới, cùng một số, vào đơn mới chứ không bị coi là nhắc lại.
#[tokio::test]
async fn tien_bao_muon_vao_don_cu() {
    for swap in [false, true] {
        TestDatabase::run(async |test| {
            let two = Twice::new(test, swap, "delivered").await;
            two.told("9", two.old_at).await;
            assert_eq!(two.paid().await, (125_000, 0), "{:?}", rows(&two.acme).await);
            two.app.clock().advance(Duration::from_days(1));
            set_status(&two.app, "far", &two.new, "delivered").await;
            two.told("10", now(&two.app).await).await;
            assert_eq!(two.paid().await, (125_000, 125_000), "{:?}", rows(&two.acme).await);
        })
        .await
        .unwrap();
    }
}

/// Tin "đã giao" của kiện cũ đã mất, hay hàng đang quay về, nên sổ ghi là nó chưa xong: nó không giành được tiền của kiện mới đã giao.
#[tokio::test]
async fn kien_cu_chua_dong_khong_gianh_tien() {
    for (swap, last) in [(false, "in_transit"), (true, "in_transit"), (false, "returning")] {
        TestDatabase::run(async |test| {
            let two = Twice::new(test, swap, last).await;
            two.app.clock().advance(Duration::from_days(1));
            set_status(&two.app, "far", &two.new, "delivered").await;
            two.told("9", now(&two.app).await).await;
            assert_eq!(two.paid().await, (0, 125_000), "{:?}", rows(&two.acme).await);
        })
        .await
        .unwrap();
    }
}

/// Hãng chỉ báo ngày, đúng ngày mã sang kiện mới: tiền có thể là của cả hai, nên chờ người chứ không đoán.
#[tokio::test]
async fn cung_ngay_thi_cho_nguoi() {
    TestDatabase::run(async |test| {
        let two = Twice::new(test, false, "delivered").await;
        two.told("9", two.new_at - Duration::from_hours(5)).await;
        assert_eq!(two.paid().await, (0, 0));
        let waits = ("waiting".to_owned(), None, Some("shipping.update_undecided".to_owned()));
        assert_eq!(rows(&two.acme).await, [waits]);
    })
    .await
    .unwrap();
}

/// Máy chủ dừng sau khi ghi tin ở nhánh, trước khi đóng dòng gốc. Rồi hãng cấp lại mã cho kiện ở khách cũ và khách cũ ghi tiền; khách cũ tạm nghỉ. Dòng còn dở ở nhánh phải nhớ là tin còn ở khách khác, nên nó chờ chứ không ghi tiền lần nữa.
#[tokio::test]
async fn dong_do_o_nhanh_thi_cho() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        hook_of(&app, "boss").await;
        next_code(&app, "X1");
        let (old_order, old) = packed(&app, "boss", &a, None).await;
        set_status(&app, "boss", &old, "delivered").await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        app.clock().advance(Duration::from_days(1));
        let said = CarrierUpdate::cash("1", "X1", 125_000, now(&app).await);
        let homes = &[acme.id().as_uuid()];
        let voice = Voice { carrier: "fake", homes };
        app.clock()
            .run(async {
                let write = acme.db().begin_write().await.unwrap();
                note(&write, &acme, voice, &said, None).await.unwrap();
                write.commit().await.unwrap();
                let write = north.db().begin_write().await.unwrap();
                let find = write.find::<Parcel>().filter(Parcel::ID.eq(uuid(&id(&old))));
                let old = find.one().await.unwrap().unwrap();
                note_there(&write, &north, voice, &said, &old).await.unwrap();
                write.commit().await.unwrap();
            })
            .await;
        // Hãng trả X1 cho kiện mới: tin đang chờ ở khách cũ được làm luôn.
        next_code(&app, "X1");
        let (new_order, _) = packed(&app, "boss", &b, None).await;
        assert_eq!(paid(&app, "boss", &new_order).await, 125_000);
        turn(&app, &acme, "suspended").await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "north", &old_order).await, 0, "{:?}", rows(&north).await);
        turn(&app, &acme, "active").await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "north", &old_order).await, 0, "{:?}", rows(&north).await);
        assert!(rows(&north).await.iter().all(|row| row.0 == "applied"));
    })
    .await
    .unwrap();
}

/// `north` tách khỏi `acme`, có tài khoản riêng nhưng người vận hành dán địa chỉ cũ; rồi `deep` tách khỏi `north`, mang theo một kiện của tài khoản đó. Tin của kiện tới địa chỉ cũ vẫn phải tới `deep`, cả khi `deep` tạm nghỉ lúc
/// tin tới; mã không ai có thì vẫn bị từ chối.
#[tokio::test]
async fn dia_chi_cu_tach_hai_lop() {
    TestDatabase::run(async |test| {
        let (app, _acme, tree) = acme(test).await;
        let hook = hook_of(&app, "boss").await;
        let a1 = shop(&app, tree.a1.as_uuid(), "A1").await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        next_code(&app, "N1");
        let (one, _) = packed(&app, "north", &a1, None).await;
        next_code(&app, "N2");
        let (two, _) = packed(&app, "north", &a1, None).await;
        app.clock().advance(Duration::from_hours(1));
        let deep = split(&app, "north", tree.a1, "deep", "spare2").await;
        drain(&app).await;
        let when = now(&app).await;
        let said = cash_at("1", "N1", 125_000, when);
        assert_eq!(send(&app, &hook, north.id(), &said).await.0.as_u16(), 200);
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "deep", &one).await, 125_000);
        let (status, answer) =
            send(&app, &hook, north.id(), &cash_at("2", "N9", 125_000, when)).await;
        assert_eq!(status.as_u16(), 503, "{answer}");
        turn(&app, &deep, "suspended").await;
        let said = cash_at("3", "N2", 125_000, when);
        assert_eq!(send(&app, &hook, north.id(), &said).await.0.as_u16(), 200);
        turn(&app, &deep, "active").await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "deep", &two).await, 125_000);
    })
    .await
    .unwrap();
}

/// Người gõ X11 thay vì X1, hãng báo tiền của X1: không ai có mã đó. Quá một ngày thì cửa hàng được báo và số liệu đếm nó; tin chỉ kể hành trình thì không. Sửa mã trước khi tin bị bỏ thì tiền vào đơn.
#[tokio::test]
async fn tien_cua_ma_go_nham_thi_bao() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (order, parcel) = packed(&app, "boss", &b, Some("X11")).await;
        let when = now(&app).await;
        let walk = json!([{"id": "0", "code": "X7", "status": "in_transit", "at": when, "collected": null}]);
        for said in [walk, cash_at("1", "X1", 125_000, when)] {
            assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        }
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(waiting_for_a_person(&app).await, (0, 0));
        pass(&app, Duration::from_hours(25)).await;
        assert_eq!(waiting_for_a_person(&app).await, (1, 1));
        super::review14::fix(&app, "boss", &parcel, "X1").await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "boss", &order).await, 125_000);
        assert_eq!(waiting_for_a_person(&app).await, (0, 1));
    })
    .await
    .unwrap();
}

/// (số liệu tổng quan, số lần đã báo) của tin chờ người.
async fn waiting_for_a_person(app: &TestApp) -> (i64, usize) {
    let sent = app.api::<FakeNotifier>().unwrap().sent();
    let told = sent.iter().filter(|one| one.kind == "shipping.update_waiting").count();
    let (_, body) = call(app, "boss", "GET", "/kernel/figures?limit=100", None).await;
    let all = body["data"].as_array().unwrap();
    let one = all.iter().find(|one| one["id"] == "shipping.updates_undecided").unwrap();
    (one["count"].as_i64().unwrap(), told)
}
