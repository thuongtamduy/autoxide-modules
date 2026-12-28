//! Một tin tiền thu hộ là tiền của đúng một đơn, cả khi hai lượt cùng đưa nó tới hai kiện ở hai khách; mã hãng cấp lại; và tin, tiền không chắc thì có người được báo.

use std::sync::Arc;

use super::review14::{acme, fix, next_code, packed, paid, rows, see, shop, split, turn};
use super::*;
use crate::api::CarrierUpdate;
use crate::entity::{Parcel, Update};
use crate::moves::lock_parcel;
use crate::service::ShippingService;
use crate::updates::{Source, Taken, Voice, claim, note, note_there};

fn cash_of(id: &str, code: &str, sum: i64) -> Value {
    json!([{"id": id, "code": code, "status": null, "at": "2026-12-20T08:00:00Z", "collected": sum}])
}

async fn parcel_row(tenant: &TenantContext, parcel: &Value) -> Parcel {
    let read = tenant.db().read_latest();
    let find = read.find::<Parcel>().filter(Parcel::ID.eq(uuid(&id(parcel))));
    find.one().await.unwrap().unwrap()
}

async fn update_row(tenant: &TenantContext, id: Uuid) -> Update {
    let read = tenant.db().read_latest();
    read.find::<Update>().filter(Update::ID.eq(id)).one().await.unwrap().unwrap()
}

/// Tin ghi lại ở khách nắm tài khoản như lúc vừa nhận, chưa ai làm theo.
async fn noted(app: &TestApp, tenant: &TenantContext, said: &CarrierUpdate) -> Uuid {
    let homes = &[tenant.id().as_uuid()];
    app.clock()
        .run(async {
            let write = tenant.db().begin_write().await.unwrap();
            let voice = Voice { carrier: "fake", homes };
            let id = note(&write, tenant, voice, said, None).await.unwrap();
            write.commit().await.unwrap();
            id
        })
        .await
}

/// Kiện 1 gõ nhầm X1 rồi theo nhánh `north` tách ra; kiện 2 ở khách cũ. Tin tiền của X1 đã ghi ở khách cũ, chưa ai làm.
struct Race {
    app: TestApp,
    acme: TenantContext,
    north: TenantContext,
    b: super::review14::Shop,
    first: (Value, Value),
    said: CarrierUpdate,
    row: Uuid,
}

async fn race(test: &TestDatabase) -> Race {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    // Khách cũ phải từng có tài khoản ở hãng thì mới nhận tin.
    hook_of(&app, "boss").await;
    let first = packed(&app, "boss", &a, Some("X1")).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    let said = CarrierUpdate::cash("1", "X1", 125_000, at("2026-12-20T08:00:00Z"));
    let row = noted(&app, &acme, &said).await;
    Race { app, acme, north, b, first, said, row }
}

impl Race {
    /// Lượt đưa tin đã chọn `parcel` ở `tenant` từ trước, nay mới chạy tiếp.
    async fn late(&self, tenant: &TenantContext, parcel: &Parcel) -> Taken {
        let service = self.app.api::<ShippingService>().unwrap();
        let homes = &[self.acme.id().as_uuid()];
        let voice = Voice { carrier: "fake", homes };
        let from = Source { tenant: &self.acme, row: self.row };
        let work = service.record(from, tenant, voice, &self.said, parcel);
        self.app.clock().run(work).await.unwrap()
    }

    async fn paid(&self, second: &Value) -> (i64, i64) {
        pass(&self.app, Duration::from_mins(20)).await;
        (paid(&self.app, "north", &self.first.0).await, paid(&self.app, "boss", second).await)
    }
}

/// Lượt thứ nhất đã chọn kiện gõ nhầm ở nhánh, chưa kịp ghi. Hãng trả X1 cho kiện 2 và kiện 2 nhận tin. Lượt thứ nhất chạy tiếp thì không được ghi tiền lần nữa ở nhánh.
#[tokio::test]
async fn luot_cham_toi_nhanh() {
    TestDatabase::run(async |test| {
        let race = race(test).await;
        let wrong = parcel_row(&race.north, &race.first.1).await;
        next_code(&race.app, "X1");
        let (second, parcel) = packed(&race.app, "boss", &race.b, None).await;
        assert_eq!(update_row(&race.acme, race.row).await.parcel_id, Some(uuid(&id(&parcel))));
        assert_eq!(race.late(&race.north, &wrong).await, Taken::Held);
        assert_eq!(race.paid(&second).await, (0, 125_000));
        let extra = rows(&race.north).await;
        assert!(extra.iter().all(|row| row.0 == "applied" && row.1.is_none()), "{extra:?}");
    })
    .await
    .unwrap();
}

/// Chiều kia: tin đã sang nhánh và làm xong ở đó, rồi lượt đã chọn kiện 2 ở khách cũ mới chạy tiếp. Nó không được mở lại dòng đã đóng.
#[tokio::test]
async fn luot_cham_o_khach_cu() {
    TestDatabase::run(async |test| {
        let race = race(test).await;
        let wrong = parcel_row(&race.north, &race.first.1).await;
        assert!(matches!(race.late(&race.north, &wrong).await, Taken::Done(_)));
        let closed = update_row(&race.acme, race.row).await;
        assert_eq!((closed.state.as_str(), closed.parcel_id), ("applied", None));
        next_code(&race.app, "X1");
        let (second, parcel) = packed(&race.app, "boss", &race.b, None).await;
        let right = parcel_row(&race.acme, &parcel).await;
        assert_eq!(race.late(&race.acme, &right).await, Taken::Done(race.row));
        assert_eq!(race.paid(&second).await, (125_000, 0));
        assert_eq!(update_row(&race.acme, race.row).await, closed);
    })
    .await
    .unwrap();
}

/// Máy chủ dừng sau khi ghi dòng ở nhánh, trước khi đóng dòng gốc: hai bên cùng còn dòng chờ, và các lượt sau vẫn chỉ ghi tiền một lần.
#[tokio::test]
async fn dung_giua_hai_khach() {
    TestDatabase::run(async |test| {
        let race = race(test).await;
        let wrong = parcel_row(&race.north, &race.first.1).await;
        race.app
            .clock()
            .run(async {
                let write = race.north.db().begin_write().await.unwrap();
                let homes = &[race.acme.id().as_uuid()];
                let voice = Voice { carrier: "fake", homes };
                note_there(&write, &race.north, voice, &race.said, &wrong).await.unwrap();
                write.commit().await.unwrap();
            })
            .await;
        next_code(&race.app, "X1");
        let (second, _) = packed(&race.app, "boss", &race.b, None).await;
        assert_eq!(race.paid(&second).await, (0, 125_000));
        for tenant in [&race.acme, &race.north] {
            let kept = rows(tenant).await;
            assert!(kept.iter().all(|row| row.0 == "applied"), "{kept:?}");
        }
    })
    .await
    .unwrap();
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
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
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
            let got = (paid(&app, "north", wrong).await, paid(&app, "boss", &right).await);
            assert!([(125_000, 0), (0, 125_000)].contains(&got), "{code}: {got:?}");
        }
    })
    .await
    .unwrap();
}

async fn cancel(app: &TestApp, who: &str, parcel: &Value) {
    let uri = format!("/shipping/parcels/{}/cancel", id(parcel));
    ok(app, who, "POST", &uri, Some(json!({"note": "thôi"}))).await;
    drain(app).await;
}

/// Hãng cấp lại X1 sau khi kiện 1 bị huỷ; mỗi kiện nay ở một nhánh đã tách. Tiền là của kiện 2 dù nhánh nào được hỏi trước, và khi nhánh của kiện 2 tạm nghỉ thì tin chờ chứ không vào kiện đã huỷ.
async fn cap_lai_sau_huy(test: &TestDatabase, swap: bool, asleep: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let [(one_shop, one_org), (two_shop, two_org)] =
        if swap { [(&b, tree.b), (&a, tree.a)] } else { [(&a, tree.a), (&b, tree.b)] };
    next_code(&app, "X1");
    let (one_order, one) = packed(&app, "boss", one_shop, None).await;
    cancel(&app, "boss", &one).await;
    split(&app, "acme", one_org, "north", "spare").await;
    drain(&app).await;
    app.clock().advance(Duration::from_hours(1));
    next_code(&app, "X1");
    let (two_order, two) = packed(&app, "boss", two_shop, None).await;
    assert_eq!(see(&app, "boss", &two).await["tracking_code"], "X1");
    let far = split(&app, "acme", two_org, "far", "spare2").await;
    drain(&app).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    if asleep {
        turn(&app, &far, "suspended").await;
    }
    let (status, answer) = send(&app, &hook, acme.id(), &cash_of("1", "X1", 125_000)).await;
    assert_eq!(status.as_u16(), 200, "{answer}");
    pass(&app, Duration::from_mins(20)).await;
    assert_eq!(paid(&app, "north", &one_order).await, 0, "{:?}", rows(&acme).await);
    if asleep {
        assert_eq!(rows(&acme).await[0].0, "waiting");
        turn(&app, &far, "active").await;
        pass(&app, Duration::from_mins(20)).await;
    }
    let got = (paid(&app, "north", &one_order).await, paid(&app, "far", &two_order).await);
    assert_eq!(got, (0, 125_000), "{:?}", rows(&acme).await);
    assert_eq!(see(&app, "north", &one).await["problem"], Value::Null);
}

#[tokio::test]
async fn cap_lai_sau_huy_nhanh_mo() {
    for swap in [false, true] {
        TestDatabase::run(async |test| cap_lai_sau_huy(test, swap, false).await).await.unwrap();
    }
}

#[tokio::test]
async fn cap_lai_sau_huy_nhanh_nghi() {
    for swap in [false, true] {
        TestDatabase::run(async |test| cap_lai_sau_huy(test, swap, true).await).await.unwrap();
    }
}

/// Kiện 1 đã giao xong ở nhánh thứ nhất, hãng cấp lại mã cho kiện 2 ở nhánh thứ hai: tin là của kiện còn đi, dù khách nào được hỏi trước.
#[tokio::test]
async fn cap_lai_kien_con_di_thang() {
    for swap in [false, true] {
        TestDatabase::run(async |test| {
            let (app, acme, tree) = acme(test).await;
            let a = shop(&app, tree.a.as_uuid(), "A").await;
            let b = shop(&app, tree.b.as_uuid(), "B").await;
            let hook = hook_of(&app, "boss").await;
            let (first, second) = if swap { (&b, &a) } else { (&a, &b) };
            let (first_org, second_org) = if swap { (tree.b, tree.a) } else { (tree.a, tree.b) };
            next_code(&app, "X1");
            let (old_order, old) = packed(&app, "boss", first, None).await;
            let uri = format!("/shipping/parcels/{}/status", id(&old));
            ok(&app, "boss", "POST", &uri, Some(json!({"status": "delivered"}))).await;
            split(&app, "acme", first_org, "north", "spare").await;
            drain(&app).await;
            app.clock().advance(Duration::from_days(10));
            next_code(&app, "X1");
            let (new_order, _) = packed(&app, "boss", second, None).await;
            split(&app, "acme", second_org, "far", "spare2").await;
            drain(&app).await;
            let now = app.clock().run(async { Timestamp::now() }).await;
            let mut said = cash_of("9", "X1", 125_000);
            said[0]["at"] = json!(now);
            let (status, answer) = send(&app, &hook, acme.id(), &said).await;
            assert_eq!(status.as_u16(), 200, "{answer}");
            pass(&app, Duration::from_mins(20)).await;
            let got = (paid(&app, "north", &old_order).await, paid(&app, "far", &new_order).await);
            assert_eq!(got, (0, 125_000), "{:?}", rows(&acme).await);
        })
        .await
        .unwrap();
    }
}

/// Như trên, và kiện còn đi ở nhánh được hỏi SAU CÙNG (tách tiếp từ một nhánh đã tách): kiện đã giao xong gặp trước không làm lượt hỏi dừng lại ở nó.
#[tokio::test]
async fn cap_lai_hoi_toi_nhanh_cuoi() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a1 = shop(&app, tree.a1.as_uuid(), "A1").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        next_code(&app, "X1");
        let (old_order, old) = packed(&app, "boss", &b, None).await;
        let uri = format!("/shipping/parcels/{}/status", id(&old));
        ok(&app, "boss", "POST", &uri, Some(json!({"status": "delivered"}))).await;
        split(&app, "acme", tree.b, "north", "spare").await;
        drain(&app).await;
        app.clock().advance(Duration::from_days(10));
        next_code(&app, "X1");
        let (new_order, _) = packed(&app, "boss", &a1, None).await;
        split(&app, "acme", tree.a, "far", "spare2").await;
        drain(&app).await;
        split(&app, "far", tree.a1, "deep", "spare").await;
        drain(&app).await;
        let now = app.clock().run(async { Timestamp::now() }).await;
        let mut said = cash_of("9", "X1", 125_000);
        said[0]["at"] = json!(now);
        assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        pass(&app, Duration::from_mins(20)).await;
        let got = (paid(&app, "north", &old_order).await, paid(&app, "deep", &new_order).await);
        assert_eq!(got, (0, 125_000), "{:?}", rows(&acme).await);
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
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        let (_, two) = packed(&app, "boss", &b, Some("X1")).await;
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
        assert_eq!(paid(&app, "north", &one_order).await, 125_000);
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

/// Tin đã làm ở nhánh tách ra, nhánh đó nay tạm nghỉ; ngay sau đó hãng cấp chính mã ấy cho một kiện ở khách cũ và gửi lại tin. Mã hãng trả là chắc, giờ của tin cũng hợp, nhưng tin TỪNG ĐƯA ĐI: chưa hỏi được nhánh thì phải chờ.
#[tokio::test]
async fn tung_dua_di_thi_cho() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (first, _) = packed(&app, "boss", &a, Some("X1")).await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        app.clock().set(at("2026-12-20T08:01:00Z"));
        let said = cash_of("1", "X1", 125_000);
        assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        drain(&app).await;
        assert_eq!(paid(&app, "north", &first).await, 125_000);
        turn(&app, &north, "suspended").await;
        app.clock().advance(Duration::from_mins(2));
        next_code(&app, "X1");
        let (second, _) = packed(&app, "boss", &b, None).await;
        assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        drain(&app).await;
        assert_eq!(paid(&app, "boss", &second).await, 0, "{:?}", rows(&acme).await);
        let handed = Some("shipping.update_handed_over".to_owned());
        assert_eq!(rows(&acme).await, [("waiting".to_owned(), None, handed)]);
        turn(&app, &north, "active").await;
        pass(&app, Duration::from_mins(20)).await;
        let got = (paid(&app, "north", &first).await, paid(&app, "boss", &second).await);
        assert_eq!(got, (125_000, 0), "{:?}", rows(&acme).await);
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
