//! Phản ví dụ của lượt kiểm độc lập thứ ba: mã vận đơn gõ tay, tin của hãng khi một nhánh đã tách đang nghỉ, đặt lại sau khi tách.

use autoxide_kernel::access::Principal;
use autoxide_testkit::MemoryStorage;

use self::outside::{SqlQueries as _, Storage};
use super::carrier::{FakeCarrier, Mood};
use super::*;

#[cfg(test)]
mod outside {
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

struct World {
    app: TestApp,
    acme: TenantContext,
    tree: Tree,
}

struct Shop {
    org: Uuid,
    fake: String,
    pan: String,
}

async fn world(test: &TestDatabase) -> World {
    let app = builder(test)
        .tenant("acme")
        .tenant_dedicated("big")
        .placement("spare")
        .placement("spare2")
        .placement("spare3")
        .principal_in("acme", "boss", boss())
        .principal_in("big", "big", boss())
        .publish_users()
        .provide::<dyn Storage>(std::sync::Arc::new(MemoryStorage::new()))
        .build()
        .await
        .unwrap();
    app.clock().set(at("2026-12-20T03:00:00Z"));
    born_earlier(&app).await;
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::plant(&acme).await;
    World { app, acme, tree }
}

fn news(id: &str, code: &Value, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

impl World {
    async fn shop(&self, org: Uuid, name: &str) -> Shop {
        let app = &self.app;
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

    async fn packed(&self, who: &str, shop: &Shop) -> (Value, Value) {
        let key = Uuid::now_v7().to_string();
        let order = order_at(&self.app, who, &key, shop.org, &shop.fake, &[(&shop.pan, 1)]).await;
        let body = json!({"order_id": order["id"]});
        let parcel = ok(&self.app, who, "POST", "/shipping/parcels", Some(body)).await;
        (order, parcel)
    }

    async fn split(&self, from: &str, org: OrgId, name: &str, place: &str) -> TenantContext {
        let made = self.app.split_tenant(from, org, name, place).await.unwrap();
        self.app.users().set(name, boss().in_tenant(made.id()));
        made
    }

    async fn seen(&self, who: &str, parcel: &Value) -> Value {
        ok(&self.app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
    }

    fn carrier(&self) -> std::sync::Arc<FakeCarrier> {
        self.app.api::<FakeCarrier>().unwrap()
    }
}

async fn status_of(world: &World, tenant: &TenantContext, status: &str) {
    let app = &world.app;
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let sql = write
        .sql("UPDATE kernel_tenants SET status = :status WHERE id = :id")
        .bind("status", status.to_owned())
        .bind("id", tenant.id().as_uuid());
    assert_eq!(sql.execute().await.unwrap(), 1);
    write.commit().await.unwrap();
    app.registry().invalidate(tenant.id());
}

async fn typed(world: &World, who: &str, shop: &Shop, code: &str) -> (Value, Value) {
    let key = Uuid::now_v7().to_string();
    let order = order_at(&world.app, who, &key, shop.org, &shop.fake, &[(&shop.pan, 1)]).await;
    let body = json!({"order_id": order["id"], "tracking_code": code});
    let parcel = ok(&world.app, who, "POST", "/shipping/parcels", Some(body)).await;
    (order, parcel)
}

async fn paid(world: &World, who: &str, order: &Value) -> i64 {
    let seen = ok(&world.app, who, "GET", &format!("/orders/{}", id(order)), None).await;
    minor(&seen["amounts"], "paid_minor")
}

/// Nhánh vừa tách bị tạm nghỉ; `acme` vẫn bán, kiện mã gõ tay của chính acme: hãng không bị chặn, tin chờ tới khi hỏi được nhánh đó.
#[tokio::test]
async fn nhanh_da_tach_tam_nghi_chan_tin_cua_khach_cu() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        world.shop(world.tree.a.as_uuid(), "A").await;
        let b = world.shop(world.tree.b.as_uuid(), "B").await;
        let old = hook_of(app, "boss").await;
        let north = world.split("acme", world.tree.a, "north", "spare").await;
        drain(app).await;
        let (order, parcel) = typed(&world, "boss", &b, "TAY1").await;
        drain(app).await;
        status_of(&world, &north, "suspended").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", &json!("TAY1"), "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        let (status, answer) = send(app, &old, world.acme.id(), &said).await;
        assert_eq!(
            (
                status.as_u16(),
                &world.seen("boss", &parcel).await["status"],
                paid(&world, "boss", &order).await
            ),
            (200, &json!("waiting"), 0),
            "{answer}"
        );
        status_of(&world, &north, "active").await;
        pass(app, Duration::from_mins(20)).await;
        assert_eq!(world.seen("boss", &parcel).await["status"], "delivered");
        assert_eq!(paid(&world, "boss", &order).await, 125_000);
    })
    .await
    .unwrap();
}

/// Như trên, mã không ai biết (vận đơn cửa hàng tự đặt ngoài hệ thống) đi cùng.
#[tokio::test]
async fn ma_la_khi_nhanh_tam_nghi() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        world.shop(world.tree.a.as_uuid(), "A").await;
        let old = hook_of(app, "boss").await;
        let north = world.split("acme", world.tree.a, "north", "spare").await;
        drain(app).await;
        status_of(&world, &north, "suspended").await;
        let said = news("1", &json!("LA1"), "picked_up", "2026-12-20T03:00:00Z", None);
        let (status, answer) = send(app, &old, world.acme.id(), &said).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
    })
    .await
    .unwrap();
}

/// `acme` gõ nhầm mã của một kiện đã theo `north`; kiện gõ nhầm giao xong (không sửa được mã); gộp về.
#[tokio::test]
async fn khach_cu_go_ma_cua_kien_da_di() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let b = world.shop(world.tree.b.as_uuid(), "B").await;
        let (_, theirs) = world.packed("boss", &a).await;
        let north = world.split("acme", world.tree.a, "north", "spare").await;
        drain(app).await;
        // Khách kia đang mở thì gõ là bị từ chối ngay (`review11.rs`); đang tạm nghỉ thì không ai biết.
        status_of(&world, &north, "suspended").await;
        let (_, mine) = typed(&world, "boss", &b, &text(&theirs["tracking_code"])).await;
        status_of(&world, &north, "active").await;
        let uri = format!("/shipping/parcels/{}", id(&mine));
        ok(app, "boss", "POST", &format!("{uri}/status"), Some(json!({"status": "delivered"})))
            .await;
        drain(app).await;
        let fixed = call(app, "boss", "PATCH", &uri, Some(json!({"tracking_code": "DUNG"}))).await;
        let merged = app.merge_tenant("north", "acme", world.tree.root).await;
        assert!(merged.is_ok(), "gộp bị chặn, sửa mã: {fixed:?}: {}", merged.err().unwrap());
    })
    .await
    .unwrap();
}

/// Trong MỘT khách: người gõ nhầm mã X vào kiện 1, rồi hãng trả đúng X cho kiện 2, giao và thu tiền.
#[tokio::test]
async fn ma_go_tay_thang_ma_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let wrong = store.order(&store.fake, &pan).await;
        let body = json!({"order_id": wrong["id"], "tracking_code": "X1"});
        let one = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        store.carrier().0.lock().unwrap().next_code = Some("X1".to_owned());
        let (right, two) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store
            .tells(news("1", &json!("X1"), "delivered", "2026-12-20T08:00:00Z", Some(125_000)))
            .await;
        drain(&store).await;
        let paid = |order: Value| minor(&order["amounts"], "paid_minor");
        assert_eq!(
            (paid(store.order_seen(&wrong).await), paid(store.order_seen(&right).await)),
            (0, 125_000),
            "một: {} hai: {}",
            store.seen(&one).await,
            store.seen(&two).await
        );
    })
    .await
    .unwrap();
}

/// Hãng nhận đặt, câu trả lời mất; lần hỏi lại bị module từ chối (nơi gửi bị bỏ); tách; khách mới đặt lại.
#[tokio::test]
async fn dat_lai_sau_tach_thanh_hai_van_don() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        world.carrier().set(Mood::LostAnswer);
        let (_, parcel) = world.packed("boss", &a).await;
        world.carrier().set(Mood::Kind);
        let sender = format!("/shipping/senders/{}", a.org);
        ok(app, "boss", "PUT", &sender, Some(json!({"sender": null}))).await;
        pass(app, Duration::from_mins(20)).await;
        let before = world.seen("boss", &parcel).await;
        assert_eq!(
            (&before["booking"], &before["problem"]),
            (&json!("refused"), &json!("shipping.sender_missing"))
        );
        let north = world.split("acme", world.tree.a, "north", "spare").await;
        drain(app).await;
        let body = json!({"sender": {"name": "N", "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "1"}});
        ok(app, "north", "PUT", &sender, Some(body)).await;
        let uri = format!("/shipping/parcels/{}/book", id(&parcel));
        let (status, answer) = call(app, "north", "POST", &uri, None).await;
        let read = north.db().read_latest();
        let row = read.find::<crate::entity::Parcel>().one().await.unwrap().unwrap();
        assert_eq!(
            (status.as_u16(), row.booked_in),
            (409, Some(world.acme.id().as_uuid())),
            "đặt lần hai bằng tài khoản khác; vận đơn đầu ở tài khoản cũ bị quên: {answer}"
        );
    })
    .await
    .unwrap();
}

/// Sau khi gộp: `acme` vào `big`, cửa hàng acme vẫn đặt tay ở trang của hãng bằng tài khoản acme, địa chỉ acme (khoá big), gõ mã.
#[tokio::test]
async fn go_ma_sau_gop_dia_chi_cu() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let old = hook_of(app, "boss").await;
        world.packed("boss", &a).await;
        let big = app.tenant("big").await.unwrap();
        let there = Tree::plant(&big).await;
        app.merge_tenant("acme", "big", there.root).await.unwrap();
        drain(app).await;
        let (order, parcel) = typed(&world, "big", &a, "TAY1").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", &json!("TAY1"), "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        let (status, answer) = send(app, &old, big.id(), &said).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
        pass(app, Duration::from_mins(20)).await;
        let (_, kept) = call(app, "big", "GET", "/shipping/updates", None).await;
        assert_eq!(
            (&world.seen("big", &parcel).await["status"], paid(&world, "big", &order).await),
            (&json!("delivered"), 125_000),
            "{kept}"
        );
    })
    .await
    .unwrap();
}

/// Chuỗi dài: acme tách north; north đặt; north gộp vào big dưới nút a; big đặt ở A; big tách nút a thành mid; mid đặt; mid gộp về acme. Mỗi tài khoản chỉ nói về kiện của nó, đúng người giữ khoá.
#[tokio::test]
async fn chuoi_dai() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let hook0 = hook_of(app, "boss").await;
        let (_, p0) = world.packed("boss", &a).await;
        let north = world.split("acme", world.tree.a, "north", "spare").await;
        drain(app).await;
        let hook1 = hook_of(app, "north").await;
        let (_, p1) = world.packed("north", &a).await;
        let big = app.tenant("big").await.unwrap();
        let there = Tree::plant(&big).await;
        app.clock().advance(Duration::from_hours(1));
        app.merge_tenant("north", "big", there.a).await.unwrap();
        drain(app).await;
        let hook2 = hook_of(app, "big").await;
        let (_, p2) = world.packed("big", &a).await;
        app.clock().advance(Duration::from_hours(1));
        let mid = world.split("big", there.a, "mid", "spare2").await;
        drain(app).await;
        let hook3 = hook_of(app, "mid").await;
        let (_, p3) = world.packed("mid", &a).await;
        let all = [&p0, &p1, &p2, &p3];
        let hooks =
            [(&hook0, world.acme.id()), (&hook1, big.id()), (&hook2, big.id()), (&hook3, mid.id())];
        app.clock().set(at("2026-12-20T09:00:00Z"));
        for (place, (hook, signer)) in hooks.iter().enumerate() {
            for (at_, parcel) in all.iter().enumerate() {
                let said = news(
                    &format!("a{place}{at_}"),
                    &parcel["tracking_code"],
                    "failed",
                    "2026-12-20T07:00:00Z",
                    None,
                );
                // Người ký bằng khoá của khách khác: không ai nhận, hay chính khách đó nhận như tin của tài khoản mình, và không nói được gì về kiện này.
                let holder = [world.acme.id(), big.id(), big.id(), mid.id()][at_];
                for wrong in [north.id(), world.acme.id(), big.id(), mid.id()] {
                    if wrong != *signer && wrong != holder {
                        let before = world.seen("mid", parcel).await["status"].clone();
                        let code = send(app, hook, wrong, &said).await.0.as_u16();
                        assert!([200, 401, 503].contains(&code), "{place} {code}");
                        assert_eq!(world.seen("mid", parcel).await["status"], before, "{place}");
                    }
                }
                assert_eq!(send(app, hook, *signer, &said).await.0.as_u16(), 200, "{place} {at_}");
                let seen = world.seen("mid", parcel).await;
                // big nắm cả tài khoản north.
                let may = place == at_
                    || (place == 2 && at_ == 1)
                    || (place == 1 && at_ == 2)
                    || at_ < place;
                if !may {
                    assert_eq!(seen["status"], "waiting", "{place} nói về {at_}");
                }
                if place == at_ {
                    assert_eq!(seen["status"], "failed", "{place}");
                }
            }
        }
        app.clock().advance(Duration::from_hours(1));
        app.merge_tenant("mid", "acme", world.tree.root).await.unwrap();
        drain(app).await;
        let hooks = [
            (&hook0, world.acme.id()),
            (&hook1, big.id()),
            (&hook2, big.id()),
            (&hook3, world.acme.id()),
        ];
        app.clock().set(at("2026-12-20T12:00:00Z"));
        for (place, (hook, signer)) in hooks.iter().enumerate() {
            let parcel = all[place];
            let said = news(
                &format!("b{place}"),
                &parcel["tracking_code"],
                "delivered",
                "2026-12-20T11:00:00Z",
                Some(125_000),
            );
            for _ in 0..2 {
                let (status, answer) = send(app, hook, *signer, &said).await;
                assert_eq!(status.as_u16(), 200, "{place} {answer}");
            }
            assert_eq!(world.seen("boss", parcel).await["status"], "delivered", "{place}");
        }
        pass(app, Duration::from_mins(20)).await;
        assert_eq!(audit_tenant(app, &world.acme).await, 4);
        assert_eq!(audit_tenant(app, &big).await, 0);
    })
    .await
    .unwrap();
}

/// Một mẻ: tin hỏng (mã có ký tự NUL) đứng trước tin tốt.
#[tokio::test]
async fn me_co_ky_tu_nul() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let mut all = news("1", &json!("A\u{0}B"), "picked_up", "2026-12-20T08:00:00Z", None);
        let good = news("2", &parcel["tracking_code"], "picked_up", "2026-12-20T08:00:00Z", None);
        all.as_array_mut().unwrap().push(good[0].clone());
        let hook = store.hook().await;
        let (status, answer) = send(&store, &hook, store.default_tenant().id(), &all).await;
        assert_eq!(
            (status.as_u16(), &store.seen(&parcel).await["status"]),
            (200, &json!("picked_up")),
            "{answer}"
        );
    })
    .await
    .unwrap();
}

/// Gõ nhầm mã X (của đơn 2) vào đơn 1, huỷ kiện 1, rồi lập kiện cho đơn 2 với đúng mã X.
#[tokio::test]
async fn ma_ket_o_kien_da_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (first, second) =
            (store.order(&store.fake, &pan).await, store.order(&store.fake, &pan).await);
        let body = json!({"order_id": first["id"], "tracking_code": "X1"});
        let one = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        let uri = format!("/shipping/parcels/{}", id(&one));
        let gone = json!({"cancelled_at_carrier": true, "note": "gõ nhầm đơn"});
        ok(&store, "boss", "POST", &format!("{uri}/cancel"), Some(gone)).await;
        let fixed = call(&store, "boss", "PATCH", &uri, Some(json!({"tracking_code": ""}))).await;
        let body = json!({"order_id": second["id"], "tracking_code": "X1"});
        let two = call(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store
            .tells(news("1", &json!("X1"), "delivered", "2026-12-20T08:00:00Z", Some(125_000)))
            .await;
        drain(&store).await;
        let paid = |order: Value| minor(&order["amounts"], "paid_minor");
        assert_eq!(
            (
                two.0.as_u16(),
                paid(store.order_seen(&first).await),
                paid(store.order_seen(&second).await)
            ),
            (201, 0, 125_000),
            "gỡ mã: {fixed:?}; lập kiện 2: {}",
            two.1
        );
    })
    .await
    .unwrap();
}

/// Khách đang giữ kiện chỉ đọc, hay tạm nghỉ, lúc hãng báo: tin chờ ở khách nắm tài khoản, và tới kiện khi khách đó trở lại, dù đã quá hạn chờ của một mã lạ.
#[tokio::test]
async fn tin_cho_khach_tro_lai() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let old = hook_of(app, "boss").await;
        let (order, parcel) = world.packed("boss", &a).await;
        let north = world.split("acme", world.tree.a, "north", "spare").await;
        drain(app).await;
        status_of(&world, &north, "suspended").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said =
            news("1", &parcel["tracking_code"], "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        for _ in 0..2 {
            assert_eq!(send(app, &old, world.acme.id(), &said).await.0.as_u16(), 200);
        }
        for _ in 0..5 {
            pass(app, Duration::from_days(1)).await;
        }
        let (_, kept) = call(app, "boss", "GET", "/shipping/updates", None).await;
        assert_eq!(kept["data"][0]["state"], "waiting", "{kept}");
        status_of(&world, &north, "active").await;
        pass(app, Duration::from_mins(20)).await;
        pass(app, Duration::from_mins(20)).await;
        assert_eq!(world.seen("north", &parcel).await["status"], "delivered");
        assert_eq!(paid(&world, "north", &order).await, 125_000);
        let (_, kept) = call(app, "boss", "GET", "/shipping/updates", None).await;
        assert_eq!(kept["data"][0]["state"], "applied", "{kept}");
    })
    .await
    .unwrap();
}
