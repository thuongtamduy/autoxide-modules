//! Tách một nhánh thành khách riêng rồi gộp về, THẬT, giữa lúc đủ mọi thứ đang dở: kiện đi cùng đơn, tiền không ghi hai lần, hãng gửi tin tới địa chỉ cũ vẫn tới đúng kiện, và
//! tài khoản của khách này không bao giờ nói được gì về kiện của khách kia.

use autoxide_kernel::access::Principal;

use super::carrier::Mood;
use super::*;
use crate::api::ParcelStatus as Status;
use crate::entity::{Cash, Parcel, Update, booking, cash_state};
use crate::moves::Step;

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

struct World {
    app: TestApp,
    acme: TenantContext,
    tree: Tree,
    /// Cách giao ở nhánh A: tự giao, và qua hãng.
    own: String,
    fake: String,
    pan: String,
    house: String,
}

/// Khách `acme` với nhánh A (sẽ tách) và B. Mọi thứ để bán của A nằm ở A.
async fn world(test: &TestDatabase) -> World {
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
    let a = tree.a.as_uuid();
    let house = json!({"code": "A", "name": "Kho A", "org_id": a});
    let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
    let pan = goods_at(&app, "CHAO", 100_000, Some(500), Some(a)).await;
    receive(&app, &house, &pan, 50).await;
    let sender = json!({"sender": {"name": "Kho A", "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "1"}});
    ok(&app, "boss", "PUT", &format!("/shipping/senders/{a}"), Some(sender)).await;
    let mut made = Vec::new();
    for (name, kind) in [("Tự giao", "own"), ("Qua hãng", "carrier")] {
        let service =
            id(&ok(&app, "boss", "POST", "/shipping/services", Some(service_body(a, name, kind)))
                .await);
        ok(
            &app,
            "boss",
            "POST",
            &format!("/shipping/services/{service}/tariffs"),
            Some(flat(25_000)),
        )
        .await;
        made.push(service);
    }
    let [own, fake] = made.try_into().unwrap();
    World { app, acme, tree, own, fake, pan, house }
}

impl World {
    async fn packed(&self, who: &str, service: &str) -> (Value, Value) {
        let key = Uuid::now_v7().to_string();
        let org = self.tree.a.as_uuid();
        let order = order_at(&self.app, who, &key, org, service, &[(&self.pan, 1)]).await;
        let body = json!({"order_id": order["id"]});
        let parcel = ok(&self.app, who, "POST", "/shipping/parcels", Some(body)).await;
        (order, parcel)
    }

    async fn split(&self) -> TenantContext {
        let north = self.app.split_tenant("acme", self.tree.a, "acme-a", "spare").await.unwrap();
        self.app.users().set("north", boss().in_tenant(north.id()));
        north
    }

    async fn merge(&self) {
        self.app.merge_tenant("acme-a", "acme", self.tree.root).await.unwrap();
    }

    async fn seen(&self, who: &str, parcel: &Value) -> Value {
        ok(&self.app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
    }

    async fn paid(&self, who: &str, order: &Value) -> i64 {
        let seen = ok(&self.app, who, "GET", &format!("/orders/{}", id(order)), None).await;
        minor(&seen["amounts"], "paid_minor")
    }

    async fn stock(&self, who: &str) -> (i64, i64) {
        let uri = format!("/inventory/warehouses/{}/stock/{}", self.house, self.pan);
        let row = ok(&self.app, who, "GET", &uri, None).await;
        (minor(&row, "on_hand"), minor(&row, "reserved"))
    }
}

fn news(id: &str, code: &Value, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

/// Sửa thẳng kiện như thể máy chủ chết đúng lúc đó.
async fn force(tenant: &TenantContext, parcel: &Value, step: &Step) {
    let write = tenant.db().begin_write().await.unwrap();
    let update = write.update::<Parcel>().filter(Parcel::ID.eq(uuid(&id(parcel))));
    let update = update
        .set(Parcel::DOING, Some(serde_json::to_string(step).unwrap()))
        .set(Parcel::DOING_BY_KIND, Some("user".to_owned()))
        .set(Parcel::DOING_AT, Some(at("2026-12-20T03:00:00Z")));
    assert_eq!(update.exec().await.unwrap(), 1);
    write.commit().await.unwrap();
}

/// Tách giữa lúc: một bước dở với đơn, một khoản tiền chưa vào đơn, một vận đơn chưa có câu trả lời, một lệnh huỷ hãng chưa trả lời, một tin đang chờ mã.
#[tokio::test]
async fn tach_giua_luc_dang_do() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let carrier = app.api::<super::carrier::FakeCarrier>().unwrap();
        let hook = hook_of(app, "boss").await;
        let (doing_order, doing) = world.packed("boss", &world.own).await;
        let (cash_order, with_cash) = world.packed("boss", &world.fake).await;
        app.clock().set(at("2026-12-20T04:00:00Z"));
        let said = news(
            "1",
            &with_cash["tracking_code"],
            "delivered",
            "2026-12-20T03:30:00Z",
            Some(125_000),
        );
        send(app, &hook, world.acme.id(), &said).await;
        let (cancel_order, cancelling) = world.packed("boss", &world.fake).await;
        carrier.set(Mood::LostAnswer);
        let (_, booking_now) = world.packed("boss", &world.fake).await;
        ok(
            app,
            "boss",
            "POST",
            &format!("/shipping/parcels/{}/cancel", id(&cancelling)),
            Some(json!({})),
        )
        .await;
        let code = carrier.0.lock().unwrap().bookings[&uuid(&id(&booking_now))].0.clone();
        send(
            app,
            &hook,
            world.acme.id(),
            &news("2", &json!(code), "picked_up", "2026-12-20T03:50:00Z", None),
        )
        .await;
        drain(app).await;
        // Bước dở: ý định đã ghi, đơn chưa biết. Tiền: đơn đã nhận, bên này chưa kịp biết.
        let mut step = Step::new(Status::Delivered, at("2026-12-20T03:20:00Z"));
        step.collected_minor = Some(125_000);
        force(&world.acme, &doing, &step).await;
        let write = world.acme.db().begin_write().await.unwrap();
        let find = Cash::PARCEL_ID.eq(uuid(&id(&with_cash)));
        let update =
            write.update::<Cash>().filter(find).set(Cash::STATE, cash_state::TO_RECORD.to_owned());
        update.set(Cash::PAYMENT_ID, None).exec().await.unwrap();
        write.commit().await.unwrap();

        let north = world.split().await;
        carrier.set(Mood::Kind);
        pass(app, Duration::from_mins(20)).await;
        pass(app, Duration::from_mins(20)).await;

        let seen = world.seen("north", &doing).await;
        assert_eq!(
            (&seen["status"], &seen["delivered_at"]),
            (&json!("delivered"), &json!("2026-12-20T03:20:00Z")),
            "{seen}"
        );
        assert_eq!(
            (world.paid("north", &doing_order).await, world.paid("north", &cash_order).await),
            (125_000, 125_000)
        );
        // Đặt, huỷ bằng tài khoản của khách cũ thì khách mới không gọi hãng: nói ra để người xử lý ở trang của hãng.
        let seen = world.seen("north", &booking_now).await;
        assert_eq!(
            (&seen["booking"], &seen["problem"]),
            (&json!("elsewhere"), &json!("shipping.booked_elsewhere")),
            "{seen}"
        );
        let seen = world.seen("north", &cancelling).await;
        assert_eq!(
            (&seen["status"], &seen["booking"]),
            (&json!("waiting"), &json!("elsewhere")),
            "{seen}"
        );
        let uri = format!("/shipping/parcels/{}/cancel", id(&cancelling));
        refused(app, "north", "POST", &uri, Some(json!({})), (409, "shipping.booked_elsewhere"))
            .await;
        ok(app, "north", "POST", &uri, Some(json!({"cancelled_at_carrier": true}))).await;
        let uri = format!("/orders/{}/cancel", id(&cancel_order));
        ok(app, "north", "POST", &uri, Some(json!({"reason": "buyer_asked"}))).await;
        drain(app).await;
        assert_eq!(audit_tenant(app, &north).await, 4);
        assert_eq!(audit_tenant(app, &world.acme).await, 0);
        refused(
            app,
            "boss",
            "GET",
            &format!("/shipping/parcels/{}", id(&doing)),
            None,
            (404, "shipping.parcel_not_found"),
        )
        .await;
    })
    .await
    .unwrap();
}

/// Sau khi tách, hãng vẫn gửi tin về kiện cũ tới địa chỉ cũ, ký bằng tài khoản cũ: tin tới đúng kiện ở khách mới. Địa chỉ mới, tài khoản mới không nói được gì về kiện cũ.
#[tokio::test]
async fn tin_toi_dia_chi_cu() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let old = hook_of(app, "boss").await;
        let (order, parcel) = world.packed("boss", &world.fake).await;
        let north = world.split().await;
        drain(app).await;
        app.clock().set(at("2026-12-20T06:00:00Z"));
        let code = &parcel["tracking_code"];
        let new = hook_of(app, "north").await;
        assert_ne!(old, new);
        let fake = news("x", code, "delivered", "2026-12-20T05:00:00Z", Some(125_000));
        assert_eq!(send(app, &new, north.id(), &fake).await.0.as_u16(), 200);
        assert_eq!(
            world.seen("north", &parcel).await["status"],
            "waiting",
            "tài khoản mới không đặt kiện này"
        );
        assert_eq!(
            send(app, &old, north.id(), &fake).await.0.as_u16(),
            503,
            "tài khoản mới dán nhầm địa chỉ cũ: từ chối, để hãng gửi lại và người ta thấy mà sửa, không nhận rồi bỏ"
        );
        let read = world.acme.db().read_latest();
        assert_eq!(read.find::<Update>().count().await.unwrap(), 0, "không giữ gì ở khách cũ");
        assert_eq!(world.seen("north", &parcel).await["status"], "waiting", "vẫn là tài khoản mới");
        for _ in 0..2 {
            let real = news("1", code, "delivered", "2026-12-20T05:00:00Z", Some(125_000));
            assert_eq!(send(app, &old, world.acme.id(), &real).await.0.as_u16(), 200);
        }
        assert_eq!(world.seen("north", &parcel).await["status"], "delivered");
        assert_eq!(world.paid("north", &order).await, 125_000);
        // Kiện mới của khách mới đặt bằng tài khoản mới, nghe tin ở địa chỉ mới. Khách cũ không nói gì được về nó.
        let (_, fresh) = world.packed("north", &world.fake).await;
        let lie = news("9", &fresh["tracking_code"], "lost", "2026-12-20T05:30:00Z", None);
        assert_eq!(send(app, &old, world.acme.id(), &lie).await.0.as_u16(), 200);
        assert_eq!(world.seen("north", &fresh).await["status"], "waiting");
        send(
            app,
            &new,
            north.id(),
            &news("3", &fresh["tracking_code"], "picked_up", "2026-12-20T05:30:00Z", None),
        )
        .await;
        assert_eq!(world.seen("north", &fresh).await["status"], "picked_up");
        assert_eq!(audit_tenant(app, &north).await, 2);
    })
    .await
    .unwrap();
}

/// Tách, làm tiếp ở khách mới, rồi gộp về giữa lúc đang dở. Tin gửi tới cả hai địa chỉ (cũ và của khách vừa bị gộp) đều tới đúng kiện, mỗi tin một lần.
#[tokio::test]
async fn gop_ve() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let body = service_body(world.tree.b.as_uuid(), "Ở lại", "pickup");
        let stays = id(&ok(app, "boss", "POST", "/shipping/services", Some(body)).await);
        let uri = format!("/shipping/services/{stays}/tariffs");
        ok(app, "boss", "POST", &uri, Some(flat(0))).await;
        let old = hook_of(app, "boss").await;
        let (first_order, first) = world.packed("boss", &world.fake).await;
        let north = world.split().await;
        drain(app).await;
        let new = hook_of(app, "north").await;
        let (second_order, second) = world.packed("north", &world.fake).await;
        let (third_order, third) = world.packed("north", &world.own).await;
        app.clock().set(at("2026-12-20T06:00:00Z"));
        // Cùng một tin nhận ở mỗi khách một lần: gộp không được vấp vì trùng khoá.
        send(
            app,
            &old,
            world.acme.id(),
            &news("e1", &first["tracking_code"], "picked_up", "2026-12-20T05:00:00Z", None),
        )
        .await;
        send(
            app,
            &old,
            world.acme.id(),
            &news("e1", &json!("LA1"), "picked_up", "2026-12-20T05:00:00Z", None),
        )
        .await;
        send(
            app,
            &new,
            north.id(),
            &news("e1", &json!("LA1"), "picked_up", "2026-12-20T05:00:00Z", None),
        )
        .await;
        let mut step = Step::new(Status::Delivered, at("2026-12-20T05:30:00Z"));
        step.collected_minor = Some(125_000);
        force(&north, &third, &step).await;

        modules_common::people_check::parted(
            &crate::people::People,
            (&world.acme, &north),
            boss().user_id(),
        )
        .await
        .unwrap();
        world.merge().await;
        pass(app, Duration::from_mins(20)).await;
        assert_eq!(world.seen("boss", &third).await["status"], "delivered");
        assert_eq!(world.paid("boss", &third_order).await, 125_000);
        // Kiện đặt ở khách cũ, đi vòng qua khách mới, nay về nhà: tài khoản lại là của mình, nên nhãn, tin, huỷ đều dùng được.
        assert_eq!(world.seen("boss", &first).await["status"], "picked_up");
        send(
            app,
            &old,
            world.acme.id(),
            &news(
                "e2",
                &first["tracking_code"],
                "delivered",
                "2026-12-20T05:45:00Z",
                Some(125_000),
            ),
        )
        .await;
        assert_eq!(world.paid("boss", &first_order).await, 125_000);
        // Địa chỉ của khách đã bị gộp nay kiểm chữ ký bằng tài khoản của khách nhận: chữ ký cũ không còn qua, và không ai giả được.
        let last = news(
            "e3",
            &second["tracking_code"],
            "delivered",
            "2026-12-20T05:50:00Z",
            Some(125_000),
        );
        assert_eq!(send(app, &new, north.id(), &last).await.0.as_u16(), 503);
        assert_eq!(send(app, &new, world.acme.id(), &last).await.0.as_u16(), 200);
        assert_eq!(world.seen("boss", &second).await["status"], "delivered");
        assert_eq!(world.paid("boss", &second_order).await, 125_000);
        assert_eq!(world.stock("boss").await, (47, 0));
        assert_eq!(audit_tenant(app, &world.acme).await, 3);
        // Hai vận đơn cùng mã của hai tài khoản nay ở chung một khách: không lẫn.
        let read = world.acme.db().read_latest();
        let rows = read
            .find::<Parcel>()
            .filter(Parcel::BOOKING.eq(booking::BOOKED.to_owned()))
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(read.find::<Update>().count().await.unwrap() >= 4);
        modules_common::people_check::joined(&crate::people::People, &world.acme, boss().user_id())
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

/// Hai tài khoản ở hai khách cho hai kiện CÙNG mã vận đơn, rồi gộp lại: tin tới địa chỉ của khách nhận không nói nó của tài khoản nào, nên không ghi vào kiện nào cả mà chờ người xem; tới địa chỉ của khách đã gộp thì rõ. Trước khi gộp thì mỗi tài khoản một kiện, không lẫn.
#[tokio::test]
async fn cung_ma_o_hai_tai_khoan() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let carrier = app.api::<super::carrier::FakeCarrier>().unwrap();
        let old = hook_of(app, "boss").await;
        world.split().await;
        drain(app).await;
        let new = hook_of(app, "north").await;
        carrier.0.lock().unwrap().next_code = Some("CHUNG1".to_owned());
        let (_, theirs) = world.packed("north", &world.fake).await;
        world.merge().await;
        drain(app).await;
        carrier.0.lock().unwrap().next_code = Some("CHUNG1".to_owned());
        let (_, ours) = world.packed("boss", &world.fake).await;
        assert_eq!(
            (&ours["tracking_code"], &theirs["tracking_code"]),
            (&json!("CHUNG1"), &json!("CHUNG1"))
        );
        app.clock().set(at("2026-12-20T06:00:00Z"));
        send(
            app,
            &old,
            world.acme.id(),
            &news("1", &json!("CHUNG1"), "picked_up", "2026-12-20T05:00:00Z", None),
        )
        .await;
        assert_eq!(
            (
                &world.seen("boss", &ours).await["status"],
                &world.seen("boss", &theirs).await["status"]
            ),
            (&json!("waiting"), &json!("waiting"))
        );
        send(
            app,
            &new,
            world.acme.id(),
            &news("1", &json!("CHUNG1"), "failed", "2026-12-20T05:30:00Z", None),
        )
        .await;
        assert_eq!(
            (
                &world.seen("boss", &ours).await["status"],
                &world.seen("boss", &theirs).await["status"]
            ),
            (&json!("waiting"), &json!("failed"))
        );
        let (_, page) = call(app, "boss", "GET", "/shipping/updates?state=waiting", None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 1, "{page}");
        // Vận đơn của tài khoản cũ: không gọi hãng bằng tài khoản mới.
        let uri = format!("/shipping/parcels/{}/label", id(&theirs));
        refused(app, "boss", "GET", &uri, None, (409, "shipping.booked_elsewhere")).await;
        drain(app).await;
        assert_eq!(audit_tenant(app, &world.acme).await, 2);
    })
    .await
    .unwrap();
}
