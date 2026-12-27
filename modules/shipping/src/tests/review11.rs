//! Phản ví dụ của lượt kiểm độc lập thứ sáu: tin đã gắn vào kiện gõ nhầm mã, mã của kiện đã huỷ hay của nhánh đã tách, hãng chưa kịp thấy vận đơn.

use std::sync::Arc;

use autoxide_kernel::access::Principal;

use self::outside::SqlQueries as _;
use super::carrier::{FakeCarrier, Mood};
use super::*;
use crate::api::ParcelStatus as Status;
use crate::entity::{Parcel, Update};
use crate::moves::Step;

#[cfg(test)]
mod outside {
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
}

fn news(id: &str, code: &str, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

async fn typed(store: &Store, pan: &str, code: &str) -> (Value, Value) {
    let order = store.order(&store.fake, pan).await;
    let body = json!({"order_id": order["id"], "tracking_code": code});
    let parcel = ok(store, "boss", "POST", "/shipping/parcels", Some(body)).await;
    (order, parcel)
}

async fn rows(tenant: &TenantContext) -> Vec<(String, Option<Uuid>, Option<String>)> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Update>().order_asc(Update::ID).all().await.unwrap();
    rows.into_iter().map(|row| (row.state, row.parcel_id, row.problem)).collect()
}

/// Nhân viên vừa bấm "đã lấy": ý định đã ghi, đang gọi `orders`.
async fn busy(app: &TestApp, tenant: &TenantContext, parcel: &Value) {
    let step = Step::new(Status::PickedUp, at("2026-12-20T07:00:00Z"));
    app.clock()
        .run(async {
            let write = tenant.db().begin_write().await.unwrap();
            let update = write.update::<Parcel>().filter(Parcel::ID.eq(uuid(&id(parcel))));
            let update = update
                .set(Parcel::DOING, Some(serde_json::to_string(&step).unwrap()))
                .set(Parcel::DOING_BY, Some(Uuid::from_u128(BOSS)))
                .set(Parcel::DOING_BY_KIND, Some("user".to_owned()))
                .set(Parcel::DOING_AT, Some(Timestamp::now()));
            assert_eq!(update.exec().await.unwrap(), 1);
            write.commit().await.unwrap();
        })
        .await;
}

async fn paid(store: &Store, order: &Value) -> i64 {
    minor(&store.order_seen(order).await["amounts"], "paid_minor")
}

/// Tin về X tới trước. Gõ nhầm X vào kiện 1 (đáng lẽ kiện 2), job chạy khi kiện 1 bận, rồi người ta sửa lại đúng: kiện 1 = Y, kiện 2 = X.
#[tokio::test]
async fn go_nham_roi_sua() {
    TestDatabase::run(async |test| sua_ma_go_nham(test).await).await.unwrap();
}

async fn sua_ma_go_nham(test: &TestDatabase) {
    {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.tells(news("1", "X", "delivered", "2026-12-20T08:00:00Z", Some(125_000))).await;
        let (one_order, one) = typed(&store, &pan, "X").await;
        store.app.clock().advance(Duration::from_mins(20));
        let tenant = store.default_tenant();
        busy(&store, &tenant, &one).await;
        drain(&store).await;
        let middle = rows(&tenant).await;
        let uri = format!("/shipping/parcels/{}", id(&one));
        ok(&store, "boss", "PATCH", &uri, Some(json!({"tracking_code": "Y"}))).await;
        let (two_order, two) = typed(&store, &pan, "X").await;
        for _ in 0..3 {
            pass(&store, Duration::from_mins(20)).await;
        }
        let got = (
            text(&store.seen(&one).await["status"]),
            paid(&store, &one_order).await,
            text(&store.seen(&two).await["status"]),
            paid(&store, &two_order).await,
        );
        let expected = ("picked_up".to_owned(), 0, "delivered".to_owned(), 125_000);
        assert_eq!(got, expected, "giữa {middle:?} cuối {:?}", rows(&tenant).await);
    }
}

/// Như trên, nhưng hãng trả chính mã X cho kiện 2 trước khi tin được làm theo.
#[tokio::test]
async fn go_nham_roi_hang_tra_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.carrier().set(Mood::LostAnswer);
        store.carrier().0.lock().unwrap().next_code = Some("X".to_owned());
        let (two_order, two) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Down);
        store.tells(news("1", "X", "delivered", "2026-12-20T08:00:00Z", Some(125_000))).await;
        let (one_order, one) = typed(&store, &pan, "X").await;
        store.app.clock().advance(Duration::from_mins(20));
        let tenant = store.default_tenant();
        busy(&store, &tenant, &one).await;
        drain(&store).await;
        store.carrier().set(Mood::Kind);
        ok(&store, "boss", "POST", &format!("/shipping/parcels/{}/book", id(&two)), None).await;
        for _ in 0..3 {
            pass(&store, Duration::from_mins(20)).await;
        }
        let got = (
            text(&store.seen(&one).await["status"]),
            paid(&store, &one_order).await,
            text(&store.seen(&two).await["status"]),
            paid(&store, &two_order).await,
        );
        let expected = ("picked_up".to_owned(), 0, "delivered".to_owned(), 125_000);
        assert_eq!(got, expected, "{:?}", rows(&tenant).await);
    })
    .await
    .unwrap();
}

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

struct Shop {
    org: Uuid,
    fake: String,
    pan: String,
}

async fn shop(app: &TestApp, org: Uuid, name: &str) -> Shop {
    let house = json!({"code": name, "name": name, "org_id": org});
    let house = id(&ok(app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
    let pan = goods_at(app, &format!("SP{name}"), 100_000, Some(500), Some(org)).await;
    receive(app, &house, &pan, 50).await;
    let sender = json!({"sender": {"name": name, "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "1"}});
    ok(app, "boss", "PUT", &format!("/shipping/senders/{org}"), Some(sender)).await;
    let body = service_body(org, "Qua hãng", "carrier");
    let fake = id(&ok(app, "boss", "POST", "/shipping/services", Some(body)).await);
    let uri = format!("/shipping/services/{fake}/tariffs");
    ok(app, "boss", "POST", &uri, Some(flat(25_000))).await;
    Shop { org, fake, pan }
}

async fn packed(app: &TestApp, shop: &Shop, code: Option<&str>) -> (Value, Value) {
    let key = Uuid::now_v7().to_string();
    let order = order_at(app, "boss", &key, shop.org, &shop.fake, &[(&shop.pan, 1)]).await;
    let mut body = json!({"order_id": order["id"]});
    if let Some(code) = code {
        body["tracking_code"] = json!(code);
    }
    let parcel = ok(app, "boss", "POST", "/shipping/parcels", Some(body)).await;
    (order, parcel)
}

async fn turn(app: &TestApp, tenant: &TenantContext, status: &str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let sql = write
        .sql("UPDATE kernel_tenants SET status = :status WHERE id = :id")
        .bind("status", status.to_owned())
        .bind("id", tenant.id().as_uuid());
    assert_eq!(sql.execute().await.unwrap(), 1);
    write.commit().await.unwrap();
    app.registry().invalidate(tenant.id());
}

async fn acme(test: &TestDatabase) -> (TestApp, TenantContext, Tree) {
    let app = builder(test)
        .tenant("acme")
        .placement("spare")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at("2026-12-20T03:00:00Z"));
    born_earlier(&app).await;
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::plant(&acme).await;
    (app, acme, tree)
}

/// Kiện 1 gõ nhầm X1 rồi HUỶ (đúng như hợp đồng: huỷ thì nhả mã) trước khi hãng trả X1 cho kiện 2. Tách, khách giữ kiện 2 tạm nghỉ, hãng báo X1 đã giao, đã thu.
#[tokio::test]
async fn kien_da_huy_nhan_tin_cua_kien_khac() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (one_order, one) = packed(&app, &b, Some("X1")).await;
        let gone = json!({"cancelled_at_carrier": true});
        ok(&app, "boss", "POST", &format!("/shipping/parcels/{}/cancel", id(&one)), Some(gone))
            .await;
        app.api::<FakeCarrier>().unwrap().0.lock().unwrap().next_code = Some("X1".to_owned());
        let (two_order, two) = packed(&app, &a, None).await;
        assert_eq!(two["booking"], "booked");
        let north = app.split_tenant("acme", tree.a, "north", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        turn(&app, &north, "suspended").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", "X1", "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        let (status, _) = send(&app, &hook, acme.id(), &said).await;
        drain(&app).await;
        turn(&app, &north, "active").await;
        for _ in 0..2 {
            pass(&app, Duration::from_mins(20)).await;
        }
        let see = async |who: &str, parcel: &Value| {
            ok(&app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
        };
        let paid = async |who: &str, order: &Value| {
            let seen = ok(&app, who, "GET", &format!("/orders/{}", id(order)), None).await;
            minor(&seen["amounts"], "paid_minor")
        };
        let got = (
            see("boss", &one).await["problem"].clone(),
            paid("boss", &one_order).await,
            text(&see("north", &two).await["status"]),
            paid("north", &two_order).await,
        );
        assert_eq!(got, (Value::Null, 0, "delivered".to_owned(), 125_000), "hãng nhận {status}");
    })
    .await
    .unwrap();
}

/// Kiện bận khi tin được gắn, rồi cả nhánh tách sang khách khác: khách mới làm nốt.
#[tokio::test]
async fn gan_roi_tach() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let hook = hook_of(&app, "boss").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", "X1", "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        send(&app, &hook, acme.id(), &said).await;
        let (order, parcel) = packed(&app, &a, Some("X1")).await;
        app.clock().advance(Duration::from_mins(20));
        busy(&app, &acme, &parcel).await;
        drain(&app).await;
        let middle = rows(&acme).await;
        assert!(middle[0].1.is_none() && middle[0].0 == "waiting", "{middle:?}");
        let north = app.split_tenant("acme", tree.a, "north", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        for _ in 0..3 {
            pass(&app, Duration::from_mins(20)).await;
        }
        send(&app, &hook, acme.id(), &said).await;
        drain(&app).await;
        let seen =
            ok(&app, "north", "GET", &format!("/shipping/parcels/{}", id(&parcel)), None).await;
        let order = ok(&app, "north", "GET", &format!("/orders/{}", id(&order)), None).await;
        let paid = minor(&order["amounts"], "paid_minor");
        assert_eq!((&seen["status"], paid), (&json!("delivered"), 125_000));
        // Tin chưa ai làm thì ở lại với khách nắm tài khoản, rồi đi tới khách đang giữ kiện.
        assert_eq!(rows(&acme).await, [("applied".to_owned(), None, None)]);
        assert_eq!(rows(&north).await.len(), 1);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// `refused` mà có mã của hãng; hãng nói không huỷ được: còn lối ra.
#[tokio::test]
async fn huy_refused_co_ma() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        for order_cancelled in [false, true] {
            store.carrier().set(Mood::Kind);
            let (order, parcel) = store.packed(&store.fake, &pan).await;
            let tenant = store.default_tenant();
            let write = tenant.db().begin_write().await.unwrap();
            let update = write.update::<Parcel>().set(Parcel::BOOKING, "refused".to_owned());
            update.filter(Parcel::ID.eq(uuid(&id(&parcel)))).exec().await.unwrap();
            write.commit().await.unwrap();
            store.carrier().set(Mood::Refuses);
            let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
            if order_cancelled {
                let gone = json!({"reason": "buyer_asked"});
                ok(&store, "boss", "POST", &format!("/orders/{}/cancel", id(&order)), Some(gone))
                    .await;
                drain(&store).await;
                let seen = store.seen(&parcel).await;
                assert_eq!(seen["problem"], "shipping.order_cancelled", "{seen}");
            } else {
                let expected = (409, "fake.refused");
                refused(&store, "boss", "POST", &uri, Some(json!({})), expected).await;
            }
            let seen = store.seen(&parcel).await;
            assert_eq!((&seen["status"], &seen["booking"]), (&json!("waiting"), &json!("booked")));
            let gone = json!({"cancelled_at_carrier": true});
            let seen = ok(&store, "boss", "POST", &uri, Some(gone)).await;
            assert_eq!((&seen["status"], &seen["problem"]), (&json!("cancelled"), &Value::Null));
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hãng im ở lần 1; người bấm lại sau `gaps[0]`, `gaps[1]`… hãng đều từ chối: kiện có kẹt không gõ được mã không, và có quên quá sớm không.
#[tokio::test]
async fn moi_khoang_cach() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 50).await;
        for (turn, (gaps, free)) in [
            (vec![5], false),
            (vec![119], false),
            (vec![121], true),
            (vec![5, 5], false),
            (vec![5, 121], true),
            (vec![121, 5], true),
            (vec![60, 60, 60, 60], false),
            (vec![60, 60, 60, 121], true),
        ]
        .into_iter()
        .enumerate()
        {
            store.carrier().set(Mood::Down);
            let (_, parcel) = store.packed(&store.fake, &pan).await;
            store.carrier().set(Mood::Refuses);
            let uri = format!("/shipping/parcels/{}", id(&parcel));
            for gap in &gaps {
                store.app.clock().advance(Duration::from_secs(*gap));
                let expected = (409, "fake.refused");
                refused(&store, "boss", "POST", &format!("{uri}/book"), None, expected).await;
            }
            let code = json!({"tracking_code": format!("G{turn}")});
            let (status, answer) = call_patch(&store, &uri, code.clone()).await;
            assert_eq!(status == 200, free, "{gaps:?} {answer}");
            if !free {
                store.app.clock().advance(Duration::from_secs(121));
                let expected = (409, "fake.refused");
                refused(&store, "boss", "POST", &format!("{uri}/book"), None, expected).await;
                let (status, answer) = call_patch(&store, &uri, code).await;
                assert_eq!(status, 200, "{gaps:?} {answer}");
            }
        }
    })
    .await
    .unwrap();
}

async fn call_patch(store: &Store, uri: &str, body: Value) -> (u16, Value) {
    let (status, answer) = call_at(store, "boss", "PATCH", uri, "*", Some(body)).await;
    (status.as_u16(), answer)
}

/// Tin "giao hụt" và "đã giao, thu tiền" chờ mã; gõ mã rồi job, webhook gửi lại, webhook gửi lại nữa chạy cùng lúc: mỗi tin đúng một lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_luc_mot_lan() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 900).await;
        let mut bad = Vec::new();
        for round in 0..4_u64 {
            store.app.clock().advance(Duration::from_hours(1));
            let base = store.clock().run(async { Timestamp::now() }).await;
            let mut all = Vec::new();
            let mut said = Vec::new();
            for turn in 0..8 {
                let code = format!("T{round}X{turn}");
                said.push(json!({"id": format!("{code}a"), "code": code, "status": "failed", "at": base, "reason": "absent"}));
                said.push(json!({"id": format!("{code}b"), "code": code, "status": "failed", "at": base + Duration::from_secs(60), "reason": "absent"}));
                said.push(json!({"id": format!("{code}c"), "code": code, "status": "delivered", "at": base + Duration::from_secs(120), "collected": 125_000}));
            }
            store.app.clock().advance(Duration::from_mins(5));
            let said = Value::Array(said);
            store.tells(said.clone()).await;
            for turn in 0..8 {
                all.push(typed(&store, &pan, &format!("T{round}X{turn}")).await);
            }
            store.app.clock().advance(Duration::from_mins(20));
            let mut tasks = Vec::new();
            for turn in 0..5_u64 {
                let (store, clock, said) = (store.clone(), store.clock().clone(), said.clone());
                tasks.push(tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(turn * 15)).await;
                    if turn == 0 {
                        clock.run(drain(&store)).await;
                    } else {
                        clock.run(async {
                            let hook = store.hook().await;
                            let tenant = store.default_tenant().id();
                            send(&store, &hook, tenant, &said).await;
                        }).await;
                    }
                }));
            }
            for task in tasks {
                task.await.unwrap();
            }
            for _ in 0..2 {
                pass(&store, Duration::from_mins(20)).await;
            }
            for (order, parcel) in &all {
                let paid = paid(&store, order).await;
                let seen = store.seen(parcel).await;
                let journey = store.journey(parcel).await;
                let count = |name: &str| journey.iter().filter(|one| one.trim_start_matches('~') == name).count();
                if seen["status"] != "delivered" || paid != 125_000 || count("failed") != 2 || count("delivered") != 1 {
                    bad.push((text(&seen["status"]), paid, journey));
                }
            }
            let waiting = rows(&store.default_tenant()).await.iter().filter(|row| row.0 != "applied" && row.0 != "late").count();
            assert_eq!(waiting, 0);
        }
        assert!(bad.is_empty(), "sai {}: {bad:?}", bad.len());
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đúng lúc job đưa tin đi thì nhân viên huỷ kiện (đã tự huỷ ở hãng): tiền không mất, tin không chờ mãi.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn huy_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 900).await;
        let mut bad = Vec::new();
        for round in 0..4_u64 {
            store.app.clock().advance(Duration::from_hours(1));
            let when = store.clock().run(async { Timestamp::now() }).await;
            let mut all = Vec::new();
            for turn in 0..8 {
                let code = format!("T{round}X{turn}");
                store.tells(json!([{"id": code, "code": code, "status": "delivered", "at": when, "collected": 125_000}])).await;
                all.push(typed(&store, &pan, &code).await);
            }
            store.app.clock().advance(Duration::from_mins(20));
            let mut tasks = vec![{
                let (store, clock) = (store.clone(), store.clock().clone());
                tokio::spawn(async move { clock.run(drain(&store)).await })
            }];
            for (turn, (_, parcel)) in all.iter().enumerate() {
                let wait = (turn as u64) * (10 + 12 * round);
                let (store, clock) = (store.clone(), store.clock().clone());
                let uri = format!("/shipping/parcels/{}/cancel", id(parcel));
                tasks.push(tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                    clock.run(call(&store, "boss", "POST", &uri, Some(json!({"cancelled_at_carrier": true})))).await;
                }));
            }
            for task in tasks {
                task.await.unwrap();
            }
            for _ in 0..2 {
                pass(&store, Duration::from_mins(20)).await;
            }
            for (order, parcel) in &all {
                let paid = paid(&store, order).await;
                let seen = store.seen(parcel).await;
                let fine = seen["status"] == "delivered" || (seen["status"] == "cancelled" && seen["problem"] == "shipping.carrier_disagrees");
                if !fine || paid != 125_000 {
                    bad.push((text(&seen["status"]), seen["problem"].clone(), paid));
                }
            }
        }
        assert!(bad.is_empty(), "{bad:?}");
    })
    .await
    .unwrap();
}

/// Hãng im lúc đầu; người bấm đặt lại, hãng nhận mà câu trả lời mất và vận đơn chưa hiện; hàng đi ngay; job tìm chưa thấy; ít giây sau vận đơn hiện ra. Tin và tiền của nó tới đâu?
#[tokio::test]
async fn hang_di_ngay_sau_lan_hoi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        drain(&store).await;
        store.carrier().set(Mood::Down);
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().advance(Duration::from_mins(14));
        let uri = format!("/shipping/parcels/{}/book", id(&parcel));
        ok(&store, "boss", "POST", &uri, None).await;
        store.app.clock().advance(Duration::from_secs(5));
        store.say(&parcel, json!({"status": "picked_up"})).await;
        store.carrier().set(Mood::Kind);
        store.app.clock().advance(Duration::from_mins(1));
        drain(&store).await;
        let middle = store.seen(&parcel).await;
        store.carrier().0.lock().unwrap().bookings.insert(uuid(&id(&parcel)), ("LATE1".to_owned(), false, 125_000));
        store.app.clock().advance(Duration::from_hours(5));
        let when = store.clock().run(async { Timestamp::now() }).await;
        store.tells(json!([{"id": "1", "code": "LATE1", "status": "delivered", "at": when, "collected": 125_000}])).await;
        for _ in 0..6 {
            pass(&store, Duration::from_days(1)).await;
        }
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], paid(&store, &order).await), (&json!("delivered"), 125_000), "giữa {} {}, cuối {} {:?}", middle["booking"], middle["problem"], seen["problem"], rows(&store.default_tenant()).await);
    })
    .await
    .unwrap();
}

/// Kiện 2 (nhánh A) có mã hãng trả X1; tách A. Khách cũ gõ X1 vào kiện của mình, lúc lập hay lúc sửa: không được, dù mã đó không còn ở đây.
#[tokio::test]
async fn go_ma_cua_nhanh_da_tach() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        app.api::<FakeCarrier>().unwrap().0.lock().unwrap().next_code = Some("X1".to_owned());
        let (two_order, two) = packed(&app, &a, None).await;
        let north = app.split_tenant("acme", tree.a, "north", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        let taken = (409, "shipping.tracking_code_taken");
        let key = Uuid::now_v7().to_string();
        let order = order_at(&app, "boss", &key, b.org, &b.fake, &[(&b.pan, 1)]).await;
        let body = json!({"order_id": order["id"], "tracking_code": "x1"});
        refused(&app, "boss", "POST", "/shipping/parcels", Some(body), taken).await;
        let (_, one) = packed(&app, &b, Some("X2")).await;
        let uri = format!("/shipping/parcels/{}", id(&one));
        refused(&app, "boss", "PATCH", &uri, Some(json!({"tracking_code": "X1"})), taken).await;
        // Để nguyên mã, hay sửa sang một mã chưa ai mang, thì được.
        ok(&app, "boss", "PATCH", &uri, Some(json!({"tracking_code": "X2"}))).await;
        ok(&app, "boss", "PATCH", &uri, Some(json!({"tracking_code": "X3"}))).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", "X1", "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        send(&app, &hook, acme.id(), &said).await;
        let uri = format!("/shipping/parcels/{}", id(&two));
        assert_eq!(ok(&app, "north", "GET", &uri, None).await["status"], "delivered");
        let seen = ok(&app, "north", "GET", &format!("/orders/{}", id(&two_order)), None).await;
        assert_eq!(minor(&seen["amounts"], "paid_minor"), 125_000);
    })
    .await
    .unwrap();
}

/// Kiện `refused` mà có mã của hãng (đặt lại hỏng sau khi gộp về), rồi tách sang khách khác: khách mới không đặt vận đơn thứ hai. (Trạng thái đặt thẳng vào bảng.)
#[tokio::test]
async fn dat_lai_o_khach_moi() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let (_, parcel) = packed(&app, &a, None).await;
        app.clock()
            .run(async {
                let write = acme.db().begin_write().await.unwrap();
                let update = write.update::<Parcel>().set(Parcel::BOOKING, "refused".to_owned());
                update.filter(Parcel::ID.eq(uuid(&id(&parcel)))).exec().await.unwrap();
                write.commit().await.unwrap();
            })
            .await;
        let north = app.split_tenant("acme", tree.a, "north", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        let uri = format!("/shipping/parcels/{}/book", id(&parcel));
        let expected = (409, "shipping.booked_elsewhere");
        refused(&app, "north", "POST", &uri, None, expected).await;
        assert_eq!(app.api::<FakeCarrier>().unwrap().live(), 1);
    })
    .await
    .unwrap();
}

/// Tin đã bị bỏ sau ba ngày; người gõ mã muộn rồi nhờ hãng gửi lại đúng tin đó.
#[tokio::test]
async fn gui_lai_sau_khi_bo() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", "X", "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        store.tells(said.clone()).await;
        for _ in 0..4 {
            pass(&store, Duration::from_days(1)).await;
        }
        let (order, parcel) = typed(&store, &pan, "X").await;
        store.tells(said).await;
        pass(&store, Duration::from_mins(20)).await;
        let got = (text(&store.seen(&parcel).await["status"]), paid(&store, &order).await);
        assert_eq!(
            got,
            ("delivered".to_owned(), 125_000),
            "{:?}",
            rows(&store.default_tenant()).await
        );
    })
    .await
    .unwrap();
}
