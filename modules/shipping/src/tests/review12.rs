//! Phản ví dụ của lượt kiểm độc lập thứ bảy: tin đang chờ, đang làm dở của hãng khi mã được sửa, khi khách tách, gộp; hỏi khách khác lúc gõ mã.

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

fn delivered() -> Value {
    news("1", "X1", "delivered", "2026-12-20T08:00:00Z", Some(125_000))
}

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

/// (khách ghi, trạng thái, kiện, mã lỗi) của mọi tin ở khách.
async fn rows(tenant: &TenantContext) -> Vec<(String, Option<Uuid>, Option<String>)> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Update>().order_asc(Update::ID).all().await.unwrap();
    rows.into_iter().map(|row| (row.state, row.parcel_id, row.problem)).collect()
}

/// Ý định `step` đã ghi vào kiện, chưa xong (đang gọi `orders`, hay máy chủ vừa dừng).
async fn doing(app: &TestApp, tenant: &TenantContext, parcel: &Value, step: &Step, kind: &str) {
    app.clock()
        .run(async {
            let write = tenant.db().begin_write().await.unwrap();
            let update = write.update::<Parcel>().filter(Parcel::ID.eq(uuid(&id(parcel))));
            let who = (kind == "user").then(|| Uuid::from_u128(BOSS));
            let update = update
                .set(Parcel::DOING, Some(serde_json::to_string(step).unwrap()))
                .set(Parcel::DOING_BY, who)
                .set(Parcel::DOING_BY_KIND, Some(kind.to_owned()))
                .set(Parcel::DOING_AT, Some(Timestamp::now()));
            assert_eq!(update.exec().await.unwrap(), 1);
            // Tin của hãng gắn vào kiện trong chính transaction ghi ý định của nó.
            if kind == "carrier" {
                let update = write.update::<Update>();
                let update = update.set(Update::PARCEL_ID, Some(uuid(&id(parcel))));
                let update = update.filter(Update::STATE.eq("waiting".to_owned()));
                assert_eq!(update.exec().await.unwrap(), 1);
            }
            write.commit().await.unwrap();
        })
        .await;
}

/// Giữ ý định của kiện là "vừa ghi" cho mọi lượt job (`until`), hay bỏ nó (đơn từ chối bước đó).
async fn held(tenant: &TenantContext, parcel: &Value, until: Option<Timestamp>) {
    let write = tenant.db().begin_write().await.unwrap();
    let mut update = write.update::<Parcel>().set(Parcel::DOING_AT, until);
    if until.is_none() {
        update = update.set(Parcel::DOING, None).set(Parcel::DOING_BY, None);
        update = update.set(Parcel::DOING_BY_KIND, None);
    }
    update.filter(Parcel::ID.eq(uuid(&id(parcel)))).exec().await.unwrap();
    write.commit().await.unwrap();
}

/// Nhân viên vừa bấm "đã lấy".
async fn busy(app: &TestApp, tenant: &TenantContext, parcel: &Value) {
    let step = Step::new(Status::PickedUp, at("2026-12-20T07:00:00Z"));
    doing(app, tenant, parcel, &step, "user").await;
}

async fn see(app: &TestApp, who: &str, parcel: &Value) -> Value {
    ok(app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
}

async fn paid(app: &TestApp, who: &str, order: &Value) -> i64 {
    let seen = ok(app, who, "GET", &format!("/orders/{}", id(order)), None).await;
    minor(&seen["amounts"], "paid_minor")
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

async fn packed(app: &TestApp, who: &str, shop: &Shop, code: Option<&str>) -> (Value, Value) {
    let key = Uuid::now_v7().to_string();
    let order = order_at(app, who, &key, shop.org, &shop.fake, &[(&shop.pan, 1)]).await;
    let mut body = json!({"order_id": order["id"]});
    if let Some(code) = code {
        body["tracking_code"] = json!(code);
    }
    let parcel = ok(app, who, "POST", "/shipping/parcels", Some(body)).await;
    (order, parcel)
}

async fn acme(test: &TestDatabase) -> (TestApp, TenantContext, Tree) {
    let app = builder(test)
        .tenant("acme")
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
    let tree = Tree::plant(&acme).await;
    (app, acme, tree)
}

async fn split(app: &TestApp, from: &str, org: OrgId, name: &str, place: &str) -> TenantContext {
    let made = app.split_tenant(from, org, name, place).await.unwrap();
    app.users().set(name, boss().in_tenant(made.id()));
    made
}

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

/// Tin X1 đang chờ ở kiện 1 (nhánh A, gõ nhầm, đang bận) thì tách A. Khách mới sửa mã kiện 1; khách cũ gõ X1 vào đúng kiện 2. Hãng gửi lại hay không, tin phải tới kiện 2.
async fn sua_ma_sau_khi_tach(test: &TestDatabase, again: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    let (_, one) = packed(&app, "boss", &a, Some("X1")).await;
    busy(&app, &acme, &one).await;
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    let uri = format!("/shipping/parcels/{}", id(&one));
    ok(&app, "north", "PATCH", &uri, Some(json!({"tracking_code": "Y1"}))).await;
    let (order, two) = packed(&app, "boss", &b, Some("X1")).await;
    for _ in 0..2 {
        pass(&app, Duration::from_mins(20)).await;
    }
    if again {
        send(&app, &hook, acme.id(), &delivered()).await;
    }
    for _ in 0..5 {
        pass(&app, Duration::from_days(1)).await;
    }
    let got = (text(&see(&app, "boss", &two).await["status"]), paid(&app, "boss", &order).await);
    let place = format!("acme {:?}, north {:?}", rows(&acme).await, rows(&north).await);
    assert_eq!(got, ("delivered".to_owned(), 125_000), "{place}");
}

#[tokio::test]
async fn sua_ma_o_khach_moi() {
    TestDatabase::run(async |test| sua_ma_sau_khi_tach(test, false).await).await.unwrap();
}

#[tokio::test]
async fn sua_ma_o_khach_moi_gui_lai() {
    TestDatabase::run(async |test| sua_ma_sau_khi_tach(test, true).await).await.unwrap();
}

/// Tin X1 đang chờ ở kiện 1 khi tách; ở khách mới kiện 1 bị huỷ trước khi tin được làm. Hãng đã lấy, đã giao và đã thu tiền: phải có người biết ("tiền hãng báo không bao giờ mất im lặng").
#[tokio::test]
async fn huy_o_khach_moi() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let hook = hook_of(&app, "boss").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let (order, one) = packed(&app, "boss", &a, Some("X1")).await;
        busy(&app, &acme, &one).await;
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        // Bước của nhân viên bị đơn từ chối: ý định bỏ, kiện vẫn chờ.
        let write = north.db().begin_write().await.unwrap();
        let update = write
            .update::<Parcel>()
            .set(Parcel::DOING, None)
            .set(Parcel::DOING_AT, None)
            .set(Parcel::DOING_BY, None)
            .set(Parcel::DOING_BY_KIND, None);
        update.filter(Parcel::ID.eq(uuid(&id(&one)))).exec().await.unwrap();
        write.commit().await.unwrap();
        let uri = format!("/shipping/parcels/{}/cancel", id(&one));
        ok(&app, "north", "POST", &uri, Some(json!({"cancelled_at_carrier": true}))).await;
        for _ in 0..5 {
            pass(&app, Duration::from_days(1)).await;
        }
        let seen = see(&app, "north", &one).await;
        let sum = paid(&app, "north", &order).await;
        assert_eq!(
            (&seen["problem"], sum),
            (&json!("shipping.carrier_disagrees"), 125_000),
            "{:?}",
            rows(&north).await
        );
    })
    .await
    .unwrap();
}

/// Cùng việc huỷ đó mà KHÔNG tách: tin vẫn tới kiện đã huỷ (đối chứng).
#[tokio::test]
async fn huy_khong_tach() {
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

/// Nhánh đang tạm nghỉ nên tin chờ ở khách cũ, rồi sang nhánh khi nó trở lại, mà kiện đang bận. Gộp về, sửa mã gõ nhầm: tin phải tới kiện nay mang mã đó.
#[tokio::test]
async fn gop_ve_roi_sua_ma() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (_, one) = packed(&app, "boss", &a, Some("X1")).await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        drain(&app).await;
        turn(&app, &north, "suspended").await;
        send(&app, &hook, acme.id(), &delivered()).await;
        turn(&app, &north, "active").await;
        app.clock().advance(Duration::from_mins(16));
        busy(&app, &north, &one).await;
        held(&north, &one, Some(at("2027-12-20T10:00:00Z"))).await;
        drain(&app).await;
        let middle = (rows(&acme).await, rows(&north).await);
        assert_eq!((&*middle.0[0].0, &*middle.1[0].0), ("applied", "waiting"), "{middle:?}");
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        held(&acme, &one, None).await;
        let uri = format!("/shipping/parcels/{}", id(&one));
        ok(&app, "boss", "PATCH", &uri, Some(json!({"tracking_code": "Y1"}))).await;
        let (order, two) = packed(&app, "boss", &b, Some("X1")).await;
        for _ in 0..5 {
            pass(&app, Duration::from_days(1)).await;
        }
        let got =
            (text(&see(&app, "boss", &two).await["status"]), paid(&app, "boss", &order).await);
        let place = format!("giữa {middle:?}, cuối {:?}", rows(&acme).await);
        assert_eq!(got, ("delivered".to_owned(), 125_000), "{place}");
    })
    .await
    .unwrap();
}

/// Tin đã được đưa sang nhánh (kiện 1, gõ nhầm, đang bận). Nhánh sửa mã; khách cũ gõ X1 vào đúng kiện 2; hãng gửi lại tin.
#[tokio::test]
async fn da_dua_sang_roi_sua_ma_gui_lai() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (_, one) = packed(&app, "boss", &a, Some("X1")).await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        drain(&app).await;
        turn(&app, &north, "suspended").await;
        send(&app, &hook, acme.id(), &delivered()).await;
        turn(&app, &north, "active").await;
        app.clock().advance(Duration::from_mins(16));
        busy(&app, &north, &one).await;
        held(&north, &one, Some(at("2027-12-20T10:00:00Z"))).await;
        drain(&app).await;
        held(&north, &one, None).await;
        let middle = (rows(&acme).await, rows(&north).await);
        assert_eq!((&*middle.0[0].0, &*middle.1[0].0), ("applied", "waiting"), "{middle:?}");
        let uri = format!("/shipping/parcels/{}", id(&one));
        ok(&app, "north", "PATCH", &uri, Some(json!({"tracking_code": "Y1"}))).await;
        let (order, two) = packed(&app, "boss", &b, Some("X1")).await;
        send(&app, &hook, acme.id(), &delivered()).await;
        for _ in 0..5 {
            pass(&app, Duration::from_days(1)).await;
        }
        send(&app, &hook, acme.id(), &delivered()).await;
        let got =
            (text(&see(&app, "boss", &two).await["status"]), paid(&app, "boss", &order).await);
        let place = format!("acme {:?}, north {:?}", rows(&acme).await, rows(&north).await);
        assert_eq!(got, ("delivered".to_owned(), 125_000), "{place}");
    })
    .await
    .unwrap();
}

/// Tách nhiều tầng (acme → north → deep): khách cũ gõ mã của kiện nay ở tầng dưới cùng thì bị từ chối; khách ở giữa gõ được, vì là tài khoản của nó. Tách rồi gộp về: gõ lại được mã chưa ai mang.
#[tokio::test]
async fn tach_nhieu_tang() {
    TestDatabase::run(async |test| {
        let (app, _, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let a1 = shop(&app, tree.a1.as_uuid(), "A1").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        app.api::<FakeCarrier>().unwrap().0.lock().unwrap().next_code = Some("X1".to_owned());
        packed(&app, "boss", &a1, None).await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        let deep = split(&app, "north", tree.a1, "deep", "spare2").await;
        drain(&app).await;
        let key = Uuid::now_v7().to_string();
        let order = order_at(&app, "boss", &key, b.org, &b.fake, &[(&b.pan, 1)]).await;
        let body = json!({"order_id": order["id"], "tracking_code": "X1"});
        let taken = (409, "shipping.tracking_code_taken");
        refused(&app, "boss", "POST", "/shipping/parcels", Some(body.clone()), taken).await;
        packed(&app, "north", &a, Some("X1")).await;
        // Khách kia tạm nghỉ: không hỏi được, người gõ không bị chặn oan.
        turn(&app, &deep, "suspended").await;
        ok(&app, "boss", "POST", "/shipping/parcels", Some(body)).await;
    })
    .await
    .unwrap();
}

/// Database của nhánh đã tách hỏng (ở đây: mất bảng). Người ở khách cũ gõ mã vận đơn vào kiện của mình.
#[tokio::test]
async fn database_cua_nhanh_hong() {
    TestDatabase::run(async |test| {
        let (app, _, tree) = acme(test).await;
        shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        let write = autoxide_testkit::all_tenants(north.database()).begin_write().await.unwrap();
        write.sql("ALTER TABLE shipping_parcel RENAME TO gone").execute().await.unwrap();
        write.commit().await.unwrap();
        let key = Uuid::now_v7().to_string();
        let order = order_at(&app, "boss", &key, b.org, &b.fake, &[(&b.pan, 1)]).await;
        let body = json!({"order_id": order["id"], "tracking_code": "Z9"});
        let (status, answer) = call(&app, "boss", "POST", "/shipping/parcels", Some(body)).await;
        assert!(status.is_success(), "{status} {answer}");
    })
    .await
    .unwrap();
}

/// acme tách north (giữ kiện X1 của tài khoản acme), rồi acme gộp vào big: big nắm tài khoản acme. Người ở big gõ X1.
#[tokio::test]
async fn go_ma_sau_khi_gop_vao_khach_khac() {
    TestDatabase::run(async |test| {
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
        split(&app, "other", top.a, "big", "spare2").await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        app.api::<FakeCarrier>().unwrap().0.lock().unwrap().next_code = Some("X1".to_owned());
        packed(&app, "boss", &a, None).await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        app.merge_tenant("acme", "big", top.a).await.unwrap();
        drain(&app).await;
        let key = Uuid::now_v7().to_string();
        let order = order_at(&app, "big", &key, b.org, &b.fake, &[(&b.pan, 1)]).await;
        let body = json!({"order_id": order["id"], "tracking_code": "X1"});
        let taken = (409, "shipping.tracking_code_taken");
        refused(&app, "big", "POST", "/shipping/parcels", Some(body), taken).await;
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
