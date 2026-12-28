//! Phản ví dụ của lượt xem lại phần sửa: mốc "đã xong quá 60 ngày" tính theo lúc tin nói; mã thật và mã gõ cùng cũ; lúc có mã; nhãn bị từ chối rồi hãng im.

use super::carrier::{FakeCarrier, Mood};
use super::review14::{acme, fix, next_code, packed, paid, rows, see, shop, split, turn};
use super::*;
use crate::entity::Parcel;

async fn now_of(app: &TestApp) -> Timestamp {
    app.clock().run(async { Timestamp::now() }).await
}

/// Tin chỉ báo tiền, xảy ra một giờ trước.
async fn cash_news(app: &TestApp, id: &str, code: &str) -> Value {
    let when = now_of(app).await - Duration::from_hours(1);
    json!([{"id": id, "code": code, "status": null, "at": when, "collected": 125_000}])
}

async fn tell(app: &TestApp, hook: &str, tenant: &TenantContext, said: &Value) {
    let (status, answer) = send(app, hook, tenant.id(), said).await;
    assert_eq!(status.as_u16(), 200, "{answer}");
}

async fn hand_over(app: &TestApp, who: &str, parcel: &Value) {
    let uri = format!("/shipping/parcels/{}/status", id(parcel));
    ok(app, who, "POST", &uri, Some(json!({"status": "delivered"}))).await;
}

async fn cancel(app: &TestApp, who: &str, parcel: &Value) {
    let uri = format!("/shipping/parcels/{}/cancel", id(parcel));
    let body = json!({"note": "thôi", "cancelled_at_carrier": true});
    ok(app, who, "POST", &uri, Some(body)).await;
}

/// Người ghi tiền bằng tay ở kiện, như tài liệu dặn.
async fn by_person(app: &TestApp, who: &str, parcel: &Value) {
    let uri = format!("/shipping/collections?parcel_id={}", id(parcel));
    let (_, page) = call(app, who, "GET", &uri, None).await;
    let uri = format!("/shipping/collections/{}/record", id(&page["data"][0]));
    ok(app, who, "POST", &uri, Some(json!({"collected_minor": 125_000}))).await;
}

/// Kiện 1 (nhánh tách ra) và kiện 2 cùng mang mã gõ tay X1, một tài khoản; cả hai đã giao, kiện 1 trước. Tin tiền của kiện 1 tới: mập mờ nên chờ. `by_hand`: người ghi tay cho đơn 1, như tài liệu dặn.
async fn cho_toi_khi_kien_that_qua_han(test: &TestDatabase, by_hand: bool, back: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (one_order, one) = packed(&app, "boss", &a, Some("X1")).await;
    split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    let (two_order, two) = packed(&app, "boss", &b, Some("X1")).await;
    hand_over(&app, "north", &one).await;
    app.clock().advance(Duration::from_days(10));
    hand_over(&app, "boss", &two).await;
    let mut who = "north";
    if back {
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        who = "boss";
    }
    pass(&app, Duration::from_days(5)).await;
    let said = cash_news(&app, "1", "X1").await;
    tell(&app, &hook, &acme, &said).await;
    let kept = rows(&acme).await;
    assert_eq!(kept, [("waiting".to_owned(), None, Some("shipping.update_undecided".to_owned()))]);
    if by_hand {
        by_person(&app, who, &one).await;
        assert_eq!(paid(&app, who, &one_order).await, 125_000);
    }
    let mut day = 0;
    while day < 62 && paid(&app, "boss", &two_order).await == 0 {
        pass(&app, Duration::from_days(5)).await;
        day += 5;
    }
    let got = (paid(&app, who, &one_order).await, paid(&app, "boss", &two_order).await);
    let expected = if by_hand { 125_000 } else { 0 };
    assert_eq!(got, (expected, 0), "ngày thứ {day}: {:?}", rows(&acme).await);
}

#[tokio::test]
async fn tin_cho_roi_vao_kien_kia_ghi_tay() {
    TestDatabase::run(async |test| cho_toi_khi_kien_that_qua_han(test, true, false).await)
        .await
        .unwrap();
}

#[tokio::test]
async fn tin_cho_roi_vao_kien_kia() {
    TestDatabase::run(async |test| cho_toi_khi_kien_that_qua_han(test, false, false).await)
        .await
        .unwrap();
}

/// Như trên, nhánh đã gộp về: hai kiện ở một khách.
#[tokio::test]
async fn tin_cho_roi_vao_kien_kia_gop_ve() {
    TestDatabase::run(async |test| cho_toi_khi_kien_that_qua_han(test, true, true).await)
        .await
        .unwrap();
}

/// Sau khi gộp: hai TÀI KHOẢN trùng mã do hãng trả. Kiện 1 (tài khoản `north`) giao trước; tin tiền của nó chờ vì mập mờ.
#[tokio::test]
async fn hai_tai_khoan_cho_toi_khi_qua_han() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        next_code(&app, "X1");
        let (two_order, two) = packed(&app, "boss", &b, None).await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        let hook = hook_of(&app, "boss").await;
        next_code(&app, "X1");
        let (one_order, one) = packed(&app, "north", &a, None).await;
        assert_eq!((&one["tracking_code"], &two["tracking_code"]), (&json!("X1"), &json!("X1")));
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        hand_over(&app, "boss", &one).await;
        app.clock().advance(Duration::from_days(10));
        hand_over(&app, "boss", &two).await;
        pass(&app, Duration::from_days(5)).await;
        let said = cash_news(&app, "1", "X1").await;
        // Tới địa chỉ của `acme`: người vận hành đã đổi nó ở trang của hãng, nên không biết là tài khoản nào.
        tell(&app, &hook, &acme, &said).await;
        by_person(&app, "boss", &one).await;
        for _ in 0..13 {
            pass(&app, Duration::from_days(5)).await;
            if paid(&app, "boss", &two_order).await > 0 {
                break;
            }
        }
        let got = (paid(&app, "boss", &one_order).await, paid(&app, "boss", &two_order).await);
        assert_eq!(got, (125_000, 0), "{:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// Cửa hàng chưa từng tách, gộp. Đơn 1 lập trước (gõ SAI1), đơn 2 lập sau, gõ nhầm X1 rồi huỷ; sửa mã đơn 1 thành X1, giao xong. `days` ngày sau hãng báo tiền của X1.
async fn huy_moi_hon(test: &TestDatabase, days: i64) {
    let store = store(test).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    let one_order = store.order(&store.fake, &pan).await;
    let body = json!({"order_id": one_order["id"], "tracking_code": "SAI1"});
    let one = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
    store.app.clock().advance(Duration::from_mins(1));
    let two_order = store.order(&store.fake, &pan).await;
    let body = json!({"order_id": two_order["id"], "tracking_code": "X1"});
    let two = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
    cancel(&store, "boss", &two).await;
    fix(&store, "boss", &one, "X1").await;
    hand_over(&store, "boss", &one).await;
    pass(&store, Duration::from_days(days)).await;
    let said = cash_news(&store, "9", "X1").await;
    store.tells(said).await;
    pass(&store, Duration::from_mins(20)).await;
    let tenant = store.default_tenant();
    let kept = rows(&tenant).await;
    assert_eq!(
        kept.last().unwrap().1,
        Some(uuid(&id(&one))),
        "tin vào kiện đã huỷ của đơn 2: {kept:?}"
    );
    assert_eq!(paid(&store, "boss", &one_order).await, 125_000);
}

#[tokio::test]
async fn huy_moi_hon_65_ngay() {
    TestDatabase::run(async |test| huy_moi_hon(test, 65).await).await.unwrap();
}

/// Đối chứng.
#[tokio::test]
async fn huy_moi_hon_50_ngay() {
    TestDatabase::run(async |test| huy_moi_hon(test, 50).await).await.unwrap();
}

/// Kiện 1 mã HÃNG TRẢ, giao xong 65 ngày. Kiện 2 (gõ nhầm X1 trước lúc hãng trả mã, nay ở nhánh đã tách). `gone`: kiện 2 vừa huỷ; không thì nó giao xong cũng đã hơn 60 ngày.
async fn ma_that_thua_ma_go(test: &TestDatabase, gone: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    // Kiện 1 lập trước, hãng chưa trả lời; kiện 2 lập sau.
    app.api::<FakeCarrier>().unwrap().set(Mood::Down);
    let (one_order, one) = packed(&app, "boss", &b, None).await;
    app.clock().advance(Duration::from_mins(1));
    let (two_order, two) = packed(&app, "boss", &a, Some("X1")).await;
    split(&app, "acme", tree.a, "north", "spare").await;
    app.api::<FakeCarrier>().unwrap().set(Mood::Kind);
    next_code(&app, "X1");
    pass(&app, Duration::from_mins(30)).await;
    let seen = see(&app, "boss", &one).await;
    assert_eq!((&seen["tracking_code"], &seen["booking"]), (&json!("X1"), &json!("booked")));
    hand_over(&app, "boss", &one).await;
    if gone {
        app.clock().advance(Duration::from_days(60));
        cancel(&app, "north", &two).await;
        app.clock().advance(Duration::from_days(5));
    } else {
        hand_over(&app, "north", &two).await;
        app.clock().advance(Duration::from_days(65));
    }
    drain(&app).await;
    let said = cash_news(&app, "9", "X1").await;
    tell(&app, &hook, &acme, &said).await;
    pass(&app, Duration::from_mins(20)).await;
    let got = (paid(&app, "boss", &one_order).await, paid(&app, "north", &two_order).await);
    assert_eq!(got.1, 0, "{got:?} {:?}", rows(&acme).await);
    let north = app.tenant("north").await.unwrap();
    let kept = rows(&north).await;
    assert!(kept.iter().all(|row| row.1.is_none()), "tin vào kiện gõ nhầm: {got:?} {kept:?}");
}

#[tokio::test]
async fn ma_that_thua_ma_go_vua_huy() {
    TestDatabase::run(async |test| ma_that_thua_ma_go(test, true).await).await.unwrap();
}

#[tokio::test]
async fn ma_that_thua_ma_go_cung_cu() {
    TestDatabase::run(async |test| ma_that_thua_ma_go(test, false).await).await.unwrap();
}

/// Hai đơn gõ cùng X1 ở hai khách, cả hai giao xong đã hơn 60 ngày: tin tiền tới muộn thì chờ người, hay tự vào một đơn?
#[tokio::test]
async fn hai_don_deu_cu() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (one_order, one) = packed(&app, "boss", &a, Some("X1")).await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        let (two_order, two) = packed(&app, "boss", &b, Some("X1")).await;
        hand_over(&app, "north", &one).await;
        hand_over(&app, "boss", &two).await;
        pass(&app, Duration::from_days(65)).await;
        let said = cash_news(&app, "9", "X1").await;
        tell(&app, &hook, &acme, &said).await;
        pass(&app, Duration::from_mins(20)).await;
        let got = (paid(&app, "north", &one_order).await, paid(&app, "boss", &two_order).await);
        assert_eq!(got, (0, 0), "đoán đơn: {:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// Mã gõ tay sau khi gộp: tin làm xong thuộc tài khoản đặt kiện; tách nhánh đó đi, gửi lại tới cả hai địa chỉ, rồi gộp về, vẫn là một lần.
#[tokio::test]
async fn gui_lai_qua_tach_gop() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        packed(&app, "boss", &b, None).await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        let theirs = hook_of(&app, "north").await;
        packed(&app, "north", &a, None).await;
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        let (order, one) = packed(&app, "boss", &b, Some("X1")).await;
        let said = cash_news(&app, "1", "X1").await;
        tell(&app, &hook, &acme, &said).await;
        assert_eq!(paid(&app, "boss", &order).await, 125_000);
        let far = split(&app, "acme", tree.b, "far", "spare2").await;
        drain(&app).await;
        let (other, _) = packed(&app, "boss", &a, Some("X9")).await;
        for hook in [&theirs, &hook] {
            tell(&app, hook, &acme, &said).await;
            pass(&app, Duration::from_mins(20)).await;
        }
        turn(&app, &far, "suspended").await;
        pass(&app, Duration::from_days(31)).await;
        tell(&app, &theirs, &acme, &said).await;
        turn(&app, &far, "active").await;
        pass(&app, Duration::from_mins(20)).await;
        // Mã ở kiện cũ nay sửa đi, và gõ vào kiện khác ở `acme`: tin cũ gửi lại không sang đó.
        fix(&app, "far", &one, "X7").await;
        let (third, _) = packed(&app, "boss", &a, Some("X1")).await;
        pass(&app, Duration::from_days(1)).await;
        tell(&app, &hook, &acme, &said).await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "far", &order).await, 125_000);
        assert_eq!(paid(&app, "boss", &other).await + paid(&app, "boss", &third).await, 0);
        let kept = rows(&acme).await;
        assert!(kept.iter().all(|row| row.0 != "waiting"), "{kept:?}");
    })
    .await
    .unwrap();
}

/// `code_at`: có khi hãng trả mã, còn nguyên qua sửa ghi chú, đi, giao; đặt lại (tách rồi gộp về) ra đúng mã cũ thì giữ lúc cũ, ra mã mới thì là lúc mới; mã gõ tay thì không có.
#[tokio::test]
async fn luc_co_ma() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        next_code(&app, "X1");
        let (_, one) = packed(&app, "boss", &a, None).await;
        let (_, hand) = packed(&app, "boss", &a, Some("X2")).await;
        let read = async |tenant: &TenantContext, parcel: &Value| {
            let read = tenant.db().read_latest();
            let find = read.find::<Parcel>().filter(Parcel::ID.eq(uuid(&id(parcel))));
            let row = find.one().await.unwrap().unwrap();
            (row.code_at, row.booking, row.tracking_key)
        };
        let first = read(&acme, &one).await.0;
        assert!(first.is_some());
        assert_eq!(read(&acme, &hand).await.0, None);
        app.clock().advance(Duration::from_hours(3));
        let uri = format!("/shipping/parcels/{}", id(&one));
        ok(
            &app,
            "boss",
            "PATCH",
            &uri,
            Some(json!({"note": "gói kỹ", "carrier_has_address": true})),
        )
        .await;
        app.api::<FakeCarrier>().unwrap().set(Mood::Refuses);
        let _ = call(&app, "boss", "POST", &format!("{uri}/cancel"), Some(json!({"note": "thôi"})))
            .await;
        app.api::<FakeCarrier>().unwrap().set(Mood::Kind);
        assert_eq!(read(&acme, &one).await.0, first);
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        app.clock().advance(Duration::from_hours(3));
        let _ = call(&app, "boss", "POST", &format!("{uri}/book"), Some(json!({}))).await;
        hand_over(&app, "boss", &one).await;
        let last = read(&acme, &one).await;
        assert_eq!(last.0, first, "{last:?}");
    })
    .await
    .unwrap();
}

/// Hãng từ chối rồi im: không đưa bản cũ; hãng im thôi thì bản cũ còn dùng; hỏi được lại thì giữ lại từ đầu.
#[tokio::test]
async fn nhan_tu_choi_roi_im() {
    TestDatabase::run(async |test| {
        let own = TestApp::builder(test).module(autoxide_files::module());
        let store = stock_up(people(builder_on(own)).build().await.unwrap()).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let label = async |query: &str| {
            store.app.clock().advance(Duration::from_secs(1));
            let uri = format!("/api/v1/shipping/parcels/{}/label{query}", id(&parcel));
            store.get(&uri).token("boss").send().await.unwrap().status_code().as_u16()
        };
        assert_eq!(label("").await, 200);
        store.carrier().set(Mood::Down);
        assert_eq!((label("?again=true").await, label("").await), (503, 200));
        store.carrier().set(Mood::Refuses);
        assert_eq!(label("?again=true").await, 409);
        store.carrier().set(Mood::Down);
        assert_eq!((label("").await, label("?again=true").await), (503, 503));
        store.carrier().set(Mood::Kind);
        assert_eq!(label("").await, 200);
        store.carrier().set(Mood::Down);
        assert_eq!(label("").await, 200);
    })
    .await
    .unwrap();
}
