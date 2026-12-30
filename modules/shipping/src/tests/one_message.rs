//! Một tin của hãng làm đúng một lần, ở đúng một kiện: mã sửa qua lại giữa các kiện, máy chủ dừng giữa chừng, kiện huỷ, tin bị bỏ rồi được nhắc lại.

use std::sync::Arc;

use super::carrier::Mood;
use super::shop::{
    Shop, acme, busy, cash_only, delivered, doing, fix, news, packed, paid, rows, see, shop,
};
use super::*;
use crate::api::ParcelStatus as Status;
use crate::entity::Parcel;
use crate::moves::Step;

/// Bước mà tin X1 của hãng ghi vào kiện 1.
fn step_of_news() -> Step {
    let mut step = Step::new(Status::Delivered, at("2026-12-20T08:00:00Z"));
    step.collected_minor = Some(125_000);
    step
}

/// Máy chủ dừng giữa bước "đã giao, thu 125.000" mà tin X1 đang làm ở kiện 1 (gõ nhầm mã). Người ta sửa mã: kiện 1 = Y, kiện 2 = X1. Một tin chỉ được làm ở một kiện.
#[tokio::test]
async fn tin_dang_lam_do_roi_sua_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        drain(&store).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let tenant = store.default_tenant();
        let shop = Shop { org: root(&store).as_uuid(), fake: store.fake.clone(), pan };
        let (one_order, one) = packed(&store, "boss", &shop, Some("X1")).await;
        // Tin tới lúc kiện bận: ghi lại. Rồi chính tin đó ghi ý định của nó và máy chủ dừng.
        busy(&store, &tenant, &one).await;
        store.tells(delivered()).await;
        doing(&store, &tenant, &one, &step_of_news(), "carrier").await;
        store.app.clock().advance(Duration::from_mins(3));
        let uri = format!("/shipping/parcels/{}", id(&one));
        ok(&store, "boss", "PATCH", &uri, Some(json!({"tracking_code": "Y1"}))).await;
        let (two_order, two) = packed(&store, "boss", &shop, Some("X1")).await;
        for _ in 0..2 {
            pass(&store, Duration::from_mins(20)).await;
        }
        let sums = (paid(&store, "boss", &one_order).await, paid(&store, "boss", &two_order).await);
        assert_eq!(
            sums.0 + sums.1,
            125_000,
            "một tin thu tiền hai lần: kiện 1 {}, kiện 2 {}; {sums:?}",
            see(&store, "boss", &one).await["status"],
            see(&store, "boss", &two).await["status"]
        );
    })
    .await
    .unwrap();
}

/// Như trên, nhưng không ai sửa gì: hãng trả lời lệnh đặt của kiện 2 bằng mã X1 trong lúc tin X1 đang làm dở ở kiện 1.
#[tokio::test]
async fn tin_dang_lam_do_thi_hang_tra_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        drain(&store).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let tenant = store.default_tenant();
        let shop = Shop { org: root(&store).as_uuid(), fake: store.fake.clone(), pan };
        let (one_order, one) = packed(&store, "boss", &shop, Some("X1")).await;
        busy(&store, &tenant, &one).await;
        store.tells(delivered()).await;
        doing(&store, &tenant, &one, &step_of_news(), "carrier").await;
        store.carrier().0.lock().unwrap().next_code = Some("X1".to_owned());
        let (two_order, two) = packed(&store, "boss", &shop, None).await;
        for _ in 0..2 {
            pass(&store, Duration::from_mins(20)).await;
        }
        let sums = (paid(&store, "boss", &one_order).await, paid(&store, "boss", &two_order).await);
        assert_eq!(
            sums.0 + sums.1,
            125_000,
            "kiện 1 {}, kiện 2 {}; {sums:?}",
            see(&store, "boss", &one).await["status"],
            see(&store, "boss", &two).await["status"]
        );
    })
    .await
    .unwrap();
}

/// Tin X1 đang chờ ở kiện 1 (gõ nhầm, đang bận). Người ta sửa mã: kiện 1 = Y1, kiện 2 = X1. Hãng gửi lại hay không, tin phải tới kiện 2.
async fn sua_ma_luc_tin_dang_cho(test: &TestDatabase, again: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    let (wrong, one) = packed(&app, "boss", &a, Some("X1")).await;
    busy(&app, &acme, &one).await;
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    fix(&app, "boss", &one, "Y1").await;
    let (order, two) = packed(&app, "boss", &b, Some("X1")).await;
    if again {
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    }
    for _ in 0..5 {
        pass(&app, Duration::from_days(1)).await;
    }
    let got = (text(&see(&app, "boss", &two).await["status"]), paid(&app, "boss", &order).await);
    assert_eq!(got, ("delivered".to_owned(), 125_000), "{:?}", rows(&acme).await);
    assert_eq!(paid(&app, "boss", &wrong).await, 0);
}

#[tokio::test]
async fn sua_ma_luc_tin_dang_cho_khong_gui_lai() {
    TestDatabase::run(async |test| sua_ma_luc_tin_dang_cho(test, false).await).await.unwrap();
}

#[tokio::test]
async fn sua_ma_luc_tin_dang_cho_co_gui_lai() {
    TestDatabase::run(async |test| sua_ma_luc_tin_dang_cho(test, true).await).await.unwrap();
}

/// Tin đã làm ở kiện 1 (gõ nhầm). Sửa mã kiện 1, gõ X1 vào kiện 2, nhờ hãng gửi lại: tin đã làm thì không làm lần nữa.
#[tokio::test]
async fn tin_da_lam_roi_sua_ma() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (one_order, one) = packed(&app, "boss", &a, Some("X1")).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        assert_eq!(send(&app, &hook, acme.id(), &cash_only()).await.0.as_u16(), 200);
        drain(&app).await;
        assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
        fix(&app, "boss", &one, "Y1").await;
        let (two_order, _) = packed(&app, "boss", &b, Some("X1")).await;
        assert_eq!(send(&app, &hook, acme.id(), &cash_only()).await.0.as_u16(), 200);
        pass(&app, Duration::from_mins(20)).await;
        let sums = (paid(&app, "boss", &one_order).await, paid(&app, "boss", &two_order).await);
        assert_eq!(sums, (125_000, 0), "{:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// Kiện bị huỷ lúc tin "đã giao, đã thu tiền" đang chờ ở nó: tin vẫn tới kiện, tiền vào đơn, và cửa hàng được báo.
#[tokio::test]
async fn huy_luc_tin_dang_cho() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        drain(&store).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let tenant = store.default_tenant();
        let shop = Shop { org: root(&store).as_uuid(), fake: store.fake.clone(), pan };
        let (order, one) = packed(&store, "boss", &shop, Some("X1")).await;
        busy(&store, &tenant, &one).await;
        store.tells(delivered()).await;
        let write = tenant.db().begin_write().await.unwrap();
        let update = write.update::<Parcel>().set(Parcel::DOING, None).set(Parcel::DOING_AT, None);
        update.filter(Parcel::ID.eq(uuid(&id(&one)))).exec().await.unwrap();
        write.commit().await.unwrap();
        let uri = format!("/shipping/parcels/{}/cancel", id(&one));
        ok(&store, "boss", "POST", &uri, Some(json!({"cancelled_at_carrier": true}))).await;
        pass(&store, Duration::from_mins(20)).await;
        let seen = see(&store, "boss", &one).await;
        let sum = paid(&store, "boss", &order).await;
        assert_eq!((&seen["problem"], sum), (&json!("shipping.carrier_disagrees"), 125_000));
        store.tells(delivered()).await;
        pass(&store, Duration::from_mins(20)).await;
        assert_eq!(store.journey(&one).await, ["waiting", "cancelled", "~delivered"]);
    })
    .await
    .unwrap();
}

/// Mã gõ nhầm vào kiện 1, kiện đó huỷ, mã gõ vào kiện 2: tin là của kiện còn sống.
#[tokio::test]
async fn kien_huy_nhuong_kien_con() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (one_order, one) = packed(&app, "boss", &b, Some("X1")).await;
        let uri = format!("/shipping/parcels/{}/cancel", id(&one));
        ok(&app, "boss", "POST", &uri, Some(json!({"cancelled_at_carrier": true}))).await;
        let (two_order, two) = packed(&app, "boss", &a, Some("X1")).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        for _ in 0..2 {
            assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        }
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(see(&app, "boss", &two).await["status"], "delivered");
        let sums = (paid(&app, "boss", &one_order).await, paid(&app, "boss", &two_order).await);
        assert_eq!(sums, (0, 125_000), "{:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// Hãng trả mã cho kiện 2 trong khi kiện 1 (gõ tay mã đó) đã giao xong: kiện 1 không đổi trạng thái, tiền, chỗ vướng.
#[tokio::test]
async fn danh_dau_kien_da_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        drain(&store).await;
        let shop = Shop { org: root(&store).as_uuid(), fake: store.fake.clone(), pan };
        let (one_order, one) = packed(&store, "boss", &shop, Some("X1")).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.tells(delivered()).await;
        let before = see(&store, "boss", &one).await;
        assert_eq!(before["status"], "delivered");
        store.carrier().0.lock().unwrap().next_code = Some("X1".to_owned());
        let (two_order, two) = packed(&store, "boss", &shop, None).await;
        assert_eq!(two["tracking_code"], "X1");
        let mut after = see(&store, "boss", &one).await;
        after["version"] = before["version"].clone();
        after["updated_at"] = before["updated_at"].clone();
        assert_eq!(before, after);
        // Tin gửi lại là tin đã làm; tin mới thì về kiện 2.
        store.tells(delivered()).await;
        assert_eq!(see(&store, "boss", &two).await["status"], "waiting");
        store.tells(news("2", "X1", "delivered", "2026-12-20T08:30:00Z", Some(125_000))).await;
        assert_eq!(see(&store, "boss", &two).await["status"], "delivered");
        drain(&store).await;
        let sums = (paid(&store, "boss", &one_order).await, paid(&store, "boss", &two_order).await);
        assert_eq!(sums, (125_000, 125_000));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hàng đi ngay sau lệnh đặt mà hãng im: lượt job đầu chưa tin câu "không có", lượt sau thì tin; không lặp mãi trong một lượt.
#[tokio::test]
async fn chua_du_hai_phut() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        drain(&store).await;
        store.carrier().set(Mood::Down);
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().advance(Duration::from_mins(14));
        let uri = format!("/shipping/parcels/{}/book", id(&parcel));
        ok(&store, "boss", "POST", &uri, None).await;
        store.say(&parcel, json!({"status": "delivered"})).await;
        store.carrier().set(Mood::Kind);
        store.app.clock().advance(Duration::from_mins(1));
        let tried = store.carrier().calls("find");
        drain(&store).await;
        assert!(store.carrier().calls("find") <= tried + 1);
        assert_eq!(store.seen(&parcel).await["booking"], "to_book");
        pass(&store, Duration::from_mins(16)).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["booking"], &seen["status"]), (&json!("none"), &json!("delivered")));
    })
    .await
    .unwrap();
}

/// Hai tin trùng mã tin và mã vận đơn nói hai điều khác nhau, cả hai tới TRƯỚC khi có kiện nào mang mã. Rồi mã được gõ.
#[tokio::test]
async fn hai_tin_khac_cung_cho() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let hook = hook_of(&app, "boss").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let first = news("1", "X1", "in_transit", "2026-12-20T07:00:00Z", None);
        assert_eq!(send(&app, &hook, acme.id(), &first).await.0.as_u16(), 200);
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        let (order, one) = packed(&app, "boss", &a, Some("X1")).await;
        for _ in 0..2 {
            pass(&app, Duration::from_mins(20)).await;
        }
        let got =
            (text(&see(&app, "boss", &one).await["status"]), paid(&app, "boss", &order).await);
        assert_eq!(got, ("delivered".to_owned(), 125_000), "{:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// Tin đã bỏ sau ba ngày, hãng nhắc lại (200), nhân viên gõ mã `later` phút sau đó.
async fn nhac_lai_roi_go(test: &TestDatabase, later: i64, resend: &str) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let hook = hook_of(&app, "boss").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    if resend == "old" {
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    }
    for _ in 0..5 {
        pass(&app, Duration::from_days(1)).await;
    }
    let first = rows(&acme).await;
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    let again = rows(&acme).await;
    if later > 0 {
        app.clock().advance(Duration::from_mins(later));
        drain(&app).await;
    }
    let waits = rows(&acme).await;
    let (order, one) = packed(&app, "boss", &a, Some("X1")).await;
    for _ in 0..2 {
        pass(&app, Duration::from_mins(20)).await;
    }
    let got = (text(&see(&app, "boss", &one).await["status"]), paid(&app, "boss", &order).await);
    assert_eq!(got, ("delivered".to_owned(), 125_000), "{first:?} {again:?} {waits:?}");
}

#[tokio::test]
async fn nhac_lai_roi_go_ngay() {
    TestDatabase::run(async |test| nhac_lai_roi_go(test, 0, "old").await).await.unwrap();
}

#[tokio::test]
async fn nhac_lai_roi_go_sau_20_phut() {
    TestDatabase::run(async |test| nhac_lai_roi_go(test, 20, "old").await).await.unwrap();
}

/// Đối chứng: tin tới lần đầu ngày thứ năm.
#[tokio::test]
async fn tin_moi_roi_go_sau_20_phut() {
    TestDatabase::run(async |test| nhac_lai_roi_go(test, 20, "new").await).await.unwrap();
}

/// Tin bị bỏ vì chưa ai biết mã; sau đó có người gõ mã, hãng gửi lại đúng tin đó: phải được xét lại, dù core nhớ tin đã nhận ba mươi ngày.
#[tokio::test]
async fn gui_lai_sau_khi_bi_bo() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.tells(delivered()).await;
        for _ in 0..4 {
            pass(&store, Duration::from_days(1)).await;
        }
        let kept = rows(&store.default_tenant()).await;
        assert_eq!(kept[0].0, "refused", "{kept:?}");
        let order = store.order(&store.fake, &pan).await;
        let body = json!({"order_id": order["id"], "tracking_code": "X9"});
        let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        fix(&store, "boss", &parcel, "X1").await;
        store.tells(delivered()).await;
        store.tells(delivered()).await;
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        assert_eq!(paid(&store, "boss", &order).await, 125_000);
        assert_eq!(rows(&store.default_tenant()).await.len(), 1);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Người đổi mã giữa hai kiện đúng lúc tin của mã đó tới, cùng lượt job và lần gửi lại: tin làm ở kiện nào cũng được, nhưng chỉ một, và không mất.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doi_ma_cung_luc_voi_tin() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 900).await;
        drain(&store).await;
        let shop = Shop { org: root(&store).as_uuid(), fake: store.fake.clone(), pan };
        let mut wrong = Vec::new();
        for round in 0..12_u64 {
            store.app.clock().advance(Duration::from_hours(1));
            let when = store.clock().run(async { Timestamp::now() }).await;
            let code = format!("X{round}");
            let (one_order, one) = packed(&store, "boss", &shop, Some(&code)).await;
            let (two_order, two) = packed(&store, "boss", &shop, Some(&format!("Y{round}"))).await;
            let said = json!([{"id": code, "code": code, "status": "delivered", "at": when, "collected": 125_000}]);
            let mut tasks = Vec::new();
            for turn in 0..3_u64 {
                let (store, clock, said) = (store.clone(), store.clock().clone(), said.clone());
                tasks.push(tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(turn * 9)).await;
                    clock.run(store.tells(said)).await;
                }));
            }
            let (other, clock) = (store.clone(), store.clock().clone());
            let uris = [&one, &two].map(|one| format!("/shipping/parcels/{}", id(one)));
            tasks.push(tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(round * 3)).await;
                let to = |code: String| Some(json!({"tracking_code": code}));
                clock
                    .run(async {
                        call(&other, "boss", "PATCH", &uris[0], to(format!("Z{round}"))).await;
                        call(&other, "boss", "PATCH", &uris[1], to(format!("X{round}"))).await;
                    })
                    .await;
            }));
            for task in tasks {
                task.await.unwrap();
            }
            for _ in 0..2 {
                pass(&store, Duration::from_mins(20)).await;
            }
            let sums =
                (paid(&store, "boss", &one_order).await, paid(&store, "boss", &two_order).await);
            let mut seen = [&one, &two].map(|_| Value::Null);
            for (seen, parcel) in seen.iter_mut().zip([&one, &two]) {
                *seen = see(&store, "boss", parcel).await["status"].clone();
            }
            let done = seen.iter().filter(|status| *status == "delivered").count();
            if sums.0 + sums.1 != 125_000 || done != 1 {
                wrong.push((round, sums, seen));
            }
        }
        assert!(wrong.is_empty(), "{wrong:?} {:?}", rows(&store.default_tenant()).await);
        audit(&store).await;
    })
    .await
    .unwrap();
}
