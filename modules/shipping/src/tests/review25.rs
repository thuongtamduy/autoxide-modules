//! Một tin tiền thu hộ là tiền của đúng một đơn, cả khi hãng trả mã đúng lúc tin tới; và tin, tiền không chắc thì có người được báo.

use std::sync::Arc;

use super::shop::{acme, fix, next_code, packed, paid, rows, see, shop, twin};
use super::*;
use crate::api::CarrierUpdate;
use crate::entity::{Parcel, Update};
use crate::moves::lock_parcel;
use crate::updates::{claim, note};

fn cash_of(id: &str, code: &str, sum: i64) -> Value {
    json!([{"id": id, "code": code, "status": null, "at": "2026-12-20T08:00:00Z", "collected": sum}])
}

async fn update_row(tenant: &TenantContext, id: Uuid) -> Update {
    let read = tenant.db().read_latest();
    read.find::<Update>().filter(Update::ID.eq(id)).one().await.unwrap().unwrap()
}

/// Tin ghi lại như lúc vừa nhận, chưa ai làm theo.
async fn noted(app: &TestApp, tenant: &TenantContext, said: &CarrierUpdate) -> Uuid {
    app.clock()
        .run(async {
            let write = tenant.db().begin_write().await.unwrap();
            let id = note(&write, tenant, "fake", said).await.unwrap();
            write.commit().await.unwrap();
            id
        })
        .await
}

/// Tin tới đúng lúc hãng trả mã đó cho kiện khác, chạy thật và cùng lúc: tổng tiền hai đơn luôn là đúng một lần thu, không phụ thuộc bên nào nhanh hơn.
#[tokio::test]
async fn tin_toi_dung_luc_hang_tra_ma() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = Arc::new(shop(&app, tree.b.as_uuid(), "B").await);
        let hook = Arc::new(hook_of(&app, "boss").await);
        let mut wrong = Vec::new();
        for round in 0..8 {
            wrong.push(packed(&app, "boss", &a, Some(&format!("X{round}"))).await.0);
        }
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let app = Arc::new(app);
        let me = acme.id();
        for (round, wrong) in wrong.iter().enumerate() {
            let code = format!("X{round}");
            next_code(&app, &code);
            let said = cash_of("1", &code, 125_000);
            let tells = (0..3).map(|_| {
                let (app, hook, said) = (app.clone(), hook.clone(), said.clone());
                let clock = app.clock().clone();
                tokio::spawn(async move {
                    clock.run(async { send(&app, &hook, me, &said).await.0.as_u16() }).await
                })
            });
            let tells: Vec<_> = tells.collect();
            let books = {
                let (app, b) = (app.clone(), b.clone());
                let clock = app.clock().clone();
                tokio::spawn(async move {
                    clock.run(async { packed(&app, "boss", &b, None).await }).await
                })
            };
            let (right, parcel) = books.await.unwrap();
            for tell in tells {
                assert_eq!(tell.await.unwrap(), 200);
            }
            assert_eq!(see(&app, "boss", &parcel).await["tracking_code"], json!(code));
            pass(&app, Duration::from_mins(20)).await;
            let got = (paid(&app, "boss", wrong).await, paid(&app, "boss", &right).await);
            assert!([(125_000, 0), (0, 125_000)].contains(&got), "{code}: {got:?}");
        }
    })
    .await
    .unwrap();
}

async fn figure(app: &TestApp, who: &str, name: &str) -> i64 {
    let (status, body) = call(app, who, "GET", "/kernel/figures?limit=100", None).await;
    assert!(status.is_success(), "{body}");
    let all = body["data"].as_array().unwrap();
    minor(all.iter().find(|one| one["id"] == name).unwrap_or_else(|| panic!("{name}")), "count")
}

fn told(app: &TestApp, kind: &str) -> usize {
    let sent = app.api::<FakeNotifier>().unwrap().sent();
    sent.into_iter().filter(|one| one.kind == kind).count()
}

/// Một mã gõ vào kiện của hai đơn: tin tiền phải chờ người. Chưa tới một ngày thì im; quá một ngày thì cửa hàng được báo đúng một lần, và số liệu tổng quan đếm nó cho tới khi có người sửa.
#[tokio::test]
async fn tin_cho_lau_thi_bao() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (one_order, _) = packed(&app, "boss", &a, Some("X1")).await;
        let (_, two) = twin(&app, &acme, &b, "X1").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        send(&app, &hook, acme.id(), &cash_of("1", "X1", 125_000)).await;
        pass(&app, Duration::from_mins(20)).await;
        let waits = ("waiting".to_owned(), None, Some("shipping.update_undecided".to_owned()));
        assert_eq!(rows(&acme).await, [waits]);
        let counted = "shipping.updates_undecided";
        let kind = "shipping.update_waiting";
        assert_eq!((figure(&app, "boss", counted).await, told(&app, kind)), (0, 0));
        pass(&app, Duration::from_hours(24)).await;
        assert_eq!((figure(&app, "boss", counted).await, told(&app, kind)), (1, 1));
        let sent = app.api::<FakeNotifier>().unwrap().sent();
        let sent = sent.into_iter().find(|one| one.kind == kind).unwrap();
        assert_eq!(sent.params, json!({"code": "X1"}));
        for _ in 0..3 {
            pass(&app, Duration::from_days(2)).await;
        }
        assert_eq!((figure(&app, "boss", counted).await, told(&app, kind)), (1, 1), "một lần");
        fix(&app, "boss", &two, "X2").await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(figure(&app, "boss", counted).await, 0);
        assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
    })
    .await
    .unwrap();
}

/// Hãng báo hai số tiền khác nhau: số đầu ở lại đơn, số sau không mất im lặng. Lần báo đầu đã lệch với số phải thu thì lần sau vẫn là một tin báo nữa.
#[tokio::test]
async fn bao_hai_so_tien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let code = text(&parcel["tracking_code"]);
        store.tells(cash_of("1", &code, 1_000)).await;
        drain(&store).await;
        let kind = "shipping.cash_odd";
        assert_eq!((figure(&store, "boss", kind).await, told(&store, kind)), (1, 1));
        store.tells(cash_of("2", &code, 125_000)).await;
        drain(&store).await;
        let cash = store.cash_of(&parcel).await;
        assert_eq!(
            (&cash["collected_minor"], &cash["also_told_minor"], &cash["odd"], &cash["problem"]),
            (&json!(1_000), &json!(125_000), &json!(true), &json!("shipping.cash_reported_twice"))
        );
        assert_eq!((figure(&store, "boss", kind).await, told(&store, kind)), (1, 2));
        // Hãng nhắc lại đúng số đó thì không báo nữa.
        store.tells(cash_of("3", &code, 125_000)).await;
        drain(&store).await;
        assert_eq!(told(&store, kind), 2);
        assert_eq!(paid(&store, "boss", &order).await, 1_000);
        let uri = format!("/shipping/collections/{}/check", id(&cash));
        ok(&store, "boss", "POST", &uri, Some(json!({"note": "hãng xác nhận 1.000"}))).await;
        assert_eq!(figure(&store, "boss", kind).await, 0);
    })
    .await
    .unwrap();
}

/// Lượt đang làm đã chọn kiện, rồi người ta sửa mã của kiện đó trước khi tin gắn vào: không được gắn nữa, và dòng tin còn nguyên cho lượt sau.
#[tokio::test]
async fn sua_ma_truoc_khi_gan() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        hook_of(&app, "boss").await;
        let (_, parcel) = packed(&app, "boss", &b, Some("X1")).await;
        let said = CarrierUpdate::cash("1", "X1", 125_000, at("2026-12-20T02:00:00Z"));
        let row = noted(&app, &acme, &said).await;
        let before = update_row(&acme, row).await;
        let try_claim = async || {
            let write = acme.db().begin_write().await.unwrap();
            let locked = lock_parcel(&write, uuid(&id(&parcel))).await.unwrap();
            let answer = claim(&write, row, &locked).await;
            write.commit().await.unwrap();
            answer.map_err(|error| error.code().to_owned())
        };
        fix(&app, "boss", &parcel, "Y1").await;
        assert_eq!(try_claim().await, Err("shipping.parcel_busy".to_owned()));
        assert_eq!(update_row(&acme, row).await, before);
        fix(&app, "boss", &parcel, "X1").await;
        assert_eq!(try_claim().await, Ok(()));
        assert_eq!(update_row(&acme, row).await.parcel_id, Some(uuid(&id(&parcel))));
    })
    .await
    .unwrap();
}

/// Sổ tin giữ 60 ngày: chuyện cũ hơn 58 ngày thì không còn biết đã làm chưa, nên không tự ghi tiền mà báo cửa hàng; mới hơn thì vẫn ghi.
#[tokio::test]
async fn chuyen_qua_cu_thi_khong_lam() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (order, _) = packed(&app, "boss", &b, Some("X1")).await;
        app.clock().set(at("2027-03-01T00:00:00Z"));
        for (key, when, sum) in
            [("1", "2027-01-01T23:00:00Z", 0), ("2", "2027-01-02T01:00:00Z", 125_000)]
        {
            let mut said = cash_of(key, "X1", 125_000);
            said[0]["at"] = json!(when);
            assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
            drain(&app).await;
            assert_eq!(paid(&app, "boss", &order).await, sum, "{:?}", rows(&acme).await);
        }
        let old = Some("shipping.update_too_old".to_owned());
        assert_eq!(rows(&acme).await[0], ("waiting".to_owned(), None, old.clone()));
        // Có tiền thì chỉ bỏ sau khi cửa hàng đã được báo.
        pass(&app, Duration::from_hours(25)).await;
        assert_eq!(told(&app, "shipping.update_waiting"), 1);
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(rows(&acme).await[0], ("refused".to_owned(), None, old));
    })
    .await
    .unwrap();
}
