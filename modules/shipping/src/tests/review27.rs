//! Khi giờ của tin không khớp với kiện nào, khi kiện bận đúng lúc tin sang khách khác, và khi khách nghỉ quá hạn chờ: tiền chờ người, không vào nhầm đơn và không mất im lặng.

use super::carrier::{FakeCarrier, Mood};
use super::review14::{acme, boss, next_code, packed, paid, rows, see, shop, split, turn};
use super::review26::{cash_at, now, set_status};
use super::*;
use crate::entity::Parcel;
use crate::moves::Step;

fn mood(app: &TestApp, mood: Mood) {
    app.api::<FakeCarrier>().unwrap().set(mood);
}

async fn told(app: &TestApp) -> usize {
    let sent = app.api::<FakeNotifier>().unwrap().sent();
    sent.iter().filter(|one| one.kind == "shipping.update_waiting").count()
}

/// Kiện cũ X1 ở `north` đã giao. Hãng cấp lại X1 cho kiện mới nhưng câu trả lời mất, và hãng câm `outage` giờ rồi mới nói ra mã. Tiền của kiện mới thu trong lúc đó: giờ của tin sớm hơn lúc máy chủ biết mã, mà không được vì thế vào đơn cũ.
async fn late_code(test: &TestDatabase, outage: i64) -> (i64, i64) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    next_code(&app, "X1");
    let (old_order, old) = packed(&app, "boss", &a, None).await;
    set_status(&app, "boss", &old, "delivered").await;
    split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    app.clock().advance(Duration::from_days(10));
    next_code(&app, "X1");
    mood(&app, Mood::LostAnswer);
    let (new_order, new) = packed(&app, "boss", &b, None).await;
    mood(&app, Mood::Down);
    assert_eq!(see(&app, "boss", &new).await["tracking_code"], Value::Null);
    app.clock().advance(Duration::from_hours(3));
    set_status(&app, "boss", &new, "delivered").await;
    let when = now(&app).await;
    let said = cash_at("9", "X1", 125_000, when);
    pass(&app, Duration::from_hours(outage)).await;
    mood(&app, Mood::Kind);
    pass(&app, Duration::from_mins(20)).await;
    assert_eq!(see(&app, "boss", &new).await["tracking_code"], "X1");
    assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    let undecided = Some("shipping.update_undecided".to_owned());
    assert_eq!(rows(&acme).await, [("waiting".to_owned(), None, undecided)]);
    (paid(&app, "north", &old_order).await, paid(&app, "boss", &new_order).await)
}

#[tokio::test]
async fn biet_ma_muon_thi_cho_nguoi() {
    for outage in [5, 30] {
        TestDatabase::run(async |test| assert_eq!(late_code(test, outage).await, (0, 0)))
            .await
            .unwrap();
    }
}

/// Người gõ X1 vào kiện cũ (đã giao); 10 ngày sau hãng trả X1 cho kiện mới. Tiền báo muộn, xảy ra 10 ngày trước khi kiện mới được lập, không vào đơn mới. `apart`: kiện cũ ở nhánh đã tách.
async fn typed_then_given(test: &TestDatabase, apart: bool) -> (i64, i64) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (old_order, old) = packed(&app, "boss", &a, Some("X1")).await;
    app.clock().advance(Duration::from_hours(1));
    set_status(&app, "boss", &old, "delivered").await;
    let when = now(&app).await;
    if apart {
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
    }
    app.clock().advance(Duration::from_days(10));
    next_code(&app, "X1");
    let (new_order, _) = packed(&app, "boss", &b, None).await;
    let said = cash_at("9", "X1", 125_000, when);
    assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    let who = if apart { "north" } else { "boss" };
    let undecided = Some("shipping.update_undecided".to_owned());
    assert_eq!(rows(&acme).await, [("waiting".to_owned(), None, undecided)]);
    (paid(&app, who, &old_order).await, paid(&app, "boss", &new_order).await)
}

#[tokio::test]
async fn tin_co_truoc_khi_lap_kien() {
    for apart in [false, true] {
        TestDatabase::run(async |test| assert_eq!(typed_then_given(test, apart).await, (0, 0)))
            .await
            .unwrap();
    }
}

/// Bộ nối đưa một giờ vô nghĩa, cũ hơn cả sổ tin: lý do là quá cũ, và tin không có tiền thì đóng ngay chứ không chờ 60 ngày.
#[tokio::test]
async fn gio_vo_nghia_la_qua_cu() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        next_code(&app, "X1");
        let (order, _) = packed(&app, "boss", &b, None).await;
        let when = now(&app).await - Duration::from_days(400);
        let walk = json!([{"id": "0", "code": "X1", "status": "in_transit", "at": when, "collected": null}]);
        for said in [walk, cash_at("1", "X1", 125_000, when)] {
            assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        }
        drain(&app).await;
        let old = Some("shipping.update_too_old".to_owned());
        let row = |state: &str| (state.to_owned(), None, old.clone());
        assert_eq!(rows(&acme).await, [row("refused"), row("waiting")]);
        assert_eq!(paid(&app, "boss", &order).await, 0);
    })
    .await
    .unwrap();
}

/// Hàng gửi ở trang của hãng, hai ngày sau người ta mới lập kiện và gõ mã: tiền hãng đã báo trước đó vẫn là của kiện này.
#[tokio::test]
async fn lap_kien_sau_khi_hang_di() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let said = cash_at("1", "X1", 125_000, now(&app).await);
        assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        pass(&app, Duration::from_days(2)).await;
        let (order, _) = packed(&app, "boss", &b, Some("X1")).await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "boss", &order).await, 125_000, "{:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// Tin tới đúng lúc người ta đang bấm một bước của kiện ở `north`, và `far`, một nhánh không liên quan, đang nghỉ. Tin đã sang `north` chắc chắn, nên bước kia xong thì làm luôn, không chờ `far`.
#[tokio::test]
async fn kien_ban_thi_khong_cho_nhanh_khac() {
    TestDatabase::run(async |test| {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let hook = hook_of(&app, "boss").await;
    let far = split(&app, "acme", tree.b, "far", "spare2").await;
    drain(&app).await;
    app.clock().advance(Duration::from_days(1));
    next_code(&app, "X1");
    let (order, parcel) = packed(&app, "boss", &a, None).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    turn(&app, &far, "suspended").await;
    app.clock().advance(Duration::from_hours(2));
    let step = Step::new(crate::api::ParcelStatus::PickedUp, now(&app).await);
    app.clock()
        .run(async {
            let write = north.db().begin_write().await.unwrap();
            let update = write.update::<Parcel>().filter(Parcel::ID.eq(uuid(&id(&parcel))));
            let update = update
                .set(Parcel::DOING, Some(serde_json::to_string(&step).unwrap()))
                .set(Parcel::DOING_BY, Some(Uuid::from_u128(BOSS)))
                .set(Parcel::DOING_BY_KIND, Some("user".to_owned()))
                .set(Parcel::DOING_AT, Some(Timestamp::now()));
            assert_eq!(update.exec().await.unwrap(), 1);
            write.commit().await.unwrap();
        })
        .await;
    let when = now(&app).await;
    let said = json!([{"id": "1", "code": "X1", "status": "delivered", "at": when, "collected": 125_000}]);
    assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
    let first = rows(&north).await;
    pass(&app, Duration::from_mins(20)).await;
    pass(&app, Duration::from_mins(20)).await;
    assert_eq!(first, [("waiting".to_owned(), None, None)], "kiện đang bận");
    assert_eq!(paid(&app, "north", &order).await, 125_000, "{:?}", rows(&north).await);
    assert_eq!(see(&app, "north", &parcel).await["status"], "delivered");
    })
    .await
    .unwrap();
}

/// Khách nắm tài khoản nghỉ lâu hơn hạn chờ của một mã không ai có, rồi trở lại: tin có tiền chỉ bị bỏ sau khi cửa hàng đã được báo.
#[tokio::test]
async fn nghi_qua_han_van_bao() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        packed(&app, "boss", &b, Some("X11")).await;
        let said = cash_at("1", "X1", 125_000, now(&app).await);
        assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        turn(&app, &acme, "suspended").await;
        pass(&app, Duration::from_days(4)).await;
        assert_eq!(told(&app).await, 0);
        turn(&app, &acme, "active").await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(told(&app).await, 1, "{:?}", rows(&acme).await);
        pass(&app, Duration::from_mins(20)).await;
        let dropped = Some("shipping.tracking_code_unknown".to_owned());
        assert_eq!(rows(&acme).await, [("refused".to_owned(), None, dropped)]);
        assert_eq!(told(&app).await, 1);
    })
    .await
    .unwrap();
}

/// `acme` cấp lại X1 (kiện cũ ở `north`, kiện mới ở `acme`), rồi `acme` gộp vào `big`. Tin tới địa chỉ của `big` (nhiều tài khoản) hay địa chỉ cũ; gửi hai lần, chạy job nhiều lượt.
async fn merged(test: &TestDatabase, old_hook: bool, asleep: bool) {
    let app = builder(test)
        .tenant("acme")
        .tenant("other")
        .placement("spare")
        .placement("spare2")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at("2026-12-20T03:00:00Z"));
    born_earlier(&app).await;
    let acme = app.tenant("acme").await.unwrap();
    let other = app.tenant("other").await.unwrap();
    let tree = Tree::plant(&acme).await;
    let top = Tree::plant(&other).await;
    let big = split(&app, "other", top.a, "big", "spare2").await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let old_uri = hook_of(&app, "boss").await;
    next_code(&app, "X1");
    let (old_order, old) = packed(&app, "boss", &a, None).await;
    app.clock().advance(Duration::from_hours(1));
    set_status(&app, "boss", &old, "delivered").await;
    let old_at = now(&app).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    app.clock().advance(Duration::from_days(10));
    next_code(&app, "X1");
    let (new_order, new) = packed(&app, "boss", &b, None).await;
    app.merge_tenant("acme", "big", top.a).await.unwrap();
    drain(&app).await;
    let new_uri = hook_of(&app, "big").await;
    let hook = if old_hook { &old_uri } else { &new_uri };
    app.clock().advance(Duration::from_days(1));
    set_status(&app, "big", &new, "delivered").await;
    if asleep {
        turn(&app, &north, "suspended").await;
    }
    let (one, two) =
        (cash_at("9", "X1", 125_000, old_at), cash_at("10", "X1", 125_000, now(&app).await));
    for said in [&one, &two, &one, &two] {
        let status = send(&app, hook, big.id(), said).await.0.as_u16();
        assert_eq!(status, 200);
        pass(&app, Duration::from_mins(20)).await;
    }
    if asleep {
        assert_eq!(paid(&app, "big", &new_order).await, if old_hook { 125_000 } else { 0 });
        turn(&app, &north, "active").await;
        pass(&app, Duration::from_mins(20)).await;
    }
    let sums = (paid(&app, "north", &old_order).await, paid(&app, "big", &new_order).await);
    assert_eq!(
        sums,
        (125_000, 125_000),
        "big {:?} north {:?}",
        rows(&big).await,
        rows(&north).await
    );
}

#[tokio::test]
async fn gop_khach_cap_lai_ma() {
    for (old_hook, asleep) in [(true, false), (false, false), (true, true), (false, true)] {
        TestDatabase::run(async |test| merged(test, old_hook, asleep).await).await.unwrap();
    }
}
