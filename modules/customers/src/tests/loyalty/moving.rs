//! Tách một nhánh thành khách thuê riêng và gộp lại khi đơn đang đi dở: điểm đi theo khách, đơn có thể ở nơi khác; không điểm nào nhân đôi, không điểm nào mất.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::OrgTree;

use super::*;

/// Tài khoản của người mua Ngân ở `acme`.
pub(super) const NGAN: u128 = 0x5a;

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(1), ALL.map(str::to_owned))
}

/// Khách thuê `acme`: gốc và nhánh Bắc.
pub(super) struct World {
    pub club: Club,
    pub acme: TenantContext,
    pub root: OrgId,
    pub north: OrgId,
}

pub(super) async fn world(test: &TestDatabase) -> World {
    test.clock().set(at(OPENING));
    let app = builder(test)
        .user("ops", 9, &["kernel.tenants.read", "kernel.tenants.manage"])
        .tenant("acme")
        .tenant_dedicated("other")
        .placement("spare")
        .principal_in("acme", "boss", boss())
        .principal_in("other", "other", boss())
        .principal_in("acme", "ngan", Principal::new(Uuid::from_u128(NGAN), []))
        .publish_users()
        .build()
        .await
        .unwrap();
    let acme = app.tenant("acme").await.unwrap();
    let north = OrgId::from_uuid(Uuid::now_v7());
    let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, acme.id()).await.unwrap();
    OrgTree::insert(&write, acme.id(), north, root, 8).await.unwrap();
    write.commit().await.unwrap();
    let mut club = Club::over(app);
    club.clock().set(at(OPENING));
    club.go(&acme, "boss");
    ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
    World { club, acme, root, north }
}

impl World {
    pub(super) async fn member_at(&self, name: &str, unit: OrgId) -> Uuid {
        let body = json!({"name": name, "org_id": unit.as_uuid()});
        let id = uuid(&customer(&self.club, self.club.who, body).await);
        self.club.enrol(id).await;
        id
    }

    /// Tách nhánh Bắc; từ nay làm việc ở đó bằng `north`.
    pub(super) async fn split(&mut self) -> TenantContext {
        let moved = self.club.app.split_tenant("acme", self.north, "acme-north", "spare").await;
        let moved = moved.unwrap();
        self.club.app.users().set("north", boss().in_tenant(moved.id()));
        settle(&self.club.app).await;
        self.club.go(&moved, "north");
        moved
    }

    /// Gộp trả lại dưới gốc cũ; `orders` có đủ các đơn `orders` ở đây.
    pub(super) async fn merge_back(&mut self, orders: &[Uuid]) {
        // Bảng của `orders` dời cùng lượt, trước khi core báo đã xong.
        for id in orders {
            self.club.orders.send(*id, &self.acme);
        }
        let acme = self.club.app.merge_tenant("acme-north", "acme", self.root).await.unwrap();
        self.club.go(&acme, "boss");
        settle(&self.club.app).await;
        self.acme = acme;
    }
}

/// Khách và đơn cùng nhánh: mọi thứ sang cùng nhau và làm tiếp ở bên mới, theo quy tắc chép sang; bên cũ không còn gì.
#[tokio::test]
async fn khach_va_don_cung_sang() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        let ada = world.member_at("Ada", world.north).await;
        let bob = world.member_at("Bob", world.root).await;
        let club = &world.club;
        club.gives(ada, 500).await;
        club.gives(bob, 70).await;
        club.buys(ada, 1_000_000).await;
        let paying = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
        let dropped = club.places(ada, &[goods(100_000)], 50).await.unwrap();
        club.told(paying).await;
        let moved = world.split().await;
        let club = &world.club;
        for id in [paying, dropped] {
            club.orders.send(id, &moved);
        }
        let seen = club.seen(ada).await;
        assert_eq!((&seen["points"], &seen["tier"]["name"]), (&json!(450), &json!("Bạc")));
        club.completes(paying).await;
        assert_eq!(club.points(ada).await, 450 + 99);
        club.cancels(dropped).await;
        assert_eq!(club.points(ada).await, 599);
        club.audit().await;
        audit(&world.acme).await;
        assert_eq!(refused(club, "GET", &format!("/{bob}/membership"), "north", None).await.0, 404);
        // Mỗi bên sửa quy tắc của mình.
        let next = json!({"starts_on": "2026-09-01", "name": "Hội miền Bắc"});
        ok(club, "POST", "/loyalty/versions", "north", Some(rules(next))).await;
        assert_eq!(
            ok(club, "GET", "/loyalty/versions", "boss", None).await.as_array().unwrap().len(),
            1
        );
        world.merge_back(&[paying, dropped]).await;
        let club = &world.club;
        assert_eq!((club.points(ada).await, club.points(bob).await), (599, 70));
        // Chương trình của bên nhận ở lại, quy tắc của bên kia không sang.
        assert_eq!(
            names(&ok(club, "GET", "/loyalty/versions", "boss", None).await),
            ["Hội bạn Ada"]
        );
        assert_eq!(club.seen(ada).await["tier"]["name"], "Bạc");
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Khách sang, đơn ở lại: đơn huỷ, hoàn tất hay trả hàng trong lúc hai bên ở riêng thì điểm giữ nguyên, gộp về mới khớp. Lần đặt dở mà nút bán ở bên kia cũng vậy.
#[tokio::test]
async fn khach_sang_don_o_lai() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        let ada = world.member_at("Ada", world.north).await;
        let club = &world.club;
        club.gives(ada, 1_000).await;
        let earned = club.buys(ada, 1_000_000).await;
        let cancelled = club.places(ada, &[goods(100_000)], 100).await.unwrap();
        let completed = club.places(ada, &[goods(1_000_000)], 0).await.unwrap();
        club.told(cancelled).await;
        club.told(completed).await;
        // Lần đặt dở ở gốc: đã lấy điểm, chưa bao giờ thành.
        let lost = Purchase::new(Uuid::now_v7(), world.root, ada, VND, Timestamp::now());
        let spent = Some(PointsSpent { points: 30, amount_minor: 3_000 });
        club.loyalty().open_order(&world.acme, &lost, spent).await.unwrap();
        assert_eq!(club.points(ada).await, 970);
        let moved = world.split().await;
        // Ở `acme`, đơn vẫn chạy: hoàn tất, huỷ, trả hàng.
        let club = &mut world.club;
        club.go(&world.acme, "boss");
        club.completes(completed).await;
        club.cancels(cancelled).await;
        club.returns(earned, 0).await;
        let rows = world.acme.db().read_latest().find::<PointsOrder>().count().await.unwrap();
        assert_eq!(rows, 0, "nothing of this customer is left here");
        club.go(&moved, "north");
        for day in ["2026-08-22", "2026-08-25"] {
            club.morning_of(day).await;
            club.reconcile().await;
            assert_eq!(
                club.points(ada).await,
                970,
                "held back until both sides are together again"
            );
            club.audit().await;
        }
        world.merge_back(&[]).await;
        // +100 huỷ, +30 lần đặt dở, +100 hoàn tất, -100 trả hàng.
        assert_eq!(world.club.points(ada).await, 970 + 100 + 30);
        world.club.audit().await;
        // Chạy lại bao nhiêu lần cũng vậy.
        world.club.morning_of("2026-08-27").await;
        assert_eq!(world.club.points(ada).await, 1_100);
    })
    .await
    .unwrap();
}

/// Khách ở lại, đơn sang: bên mới đặt được, hoàn tất được mà không ai có điểm hai lần; gộp về thì đơn đặt lúc ở riêng cũng được tính.
#[tokio::test]
async fn khach_o_lai_don_sang() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        let ada = world.member_at("Ada", world.root).await;
        let club = &world.club;
        club.gives(ada, 200).await;
        let order = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
        club.told(order).await;
        let moved = world.split().await;
        let club = &mut world.club;
        club.orders.send(order, &moved);
        club.completes(order).await;
        // Giỏ ở bên mới vẫn cầm ID của Ada: ở đó không có ai như vậy.
        assert_eq!(club.price(ada, 10, &[goods(100_000)], true).await.unwrap(), None);
        let apart = club.places(ada, &[goods(500_000)], 0).await.unwrap();
        club.completes(apart).await;
        club.go(&world.acme, "boss");
        assert_eq!(club.points(ada).await, 100);
        world.merge_back(&[order, apart]).await;
        assert_eq!(world.club.points(ada).await, 100 + 99 + 50);
        world.club.audit().await;
    })
    .await
    .unwrap();
}

/// Hai khách thuê khác hẳn chương trình gộp lại: điểm giữ giá trị của nó, nợ và điểm khác giá trị bù nhau theo tiền, hạng xét theo quy tắc của bên nhận.
#[tokio::test]
async fn hai_chuong_trinh_khac_nhau() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        let ada = world.member_at("Ada", world.root).await;
        world.club.gives(ada, 10).await;
        let other = world.club.app.tenant("other").await.unwrap();
        let write = autoxide_testkit::all_tenants(other.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, other.id()).await.unwrap();
        write.commit().await.unwrap();
        let acme = world.acme.clone();
        let club = &mut world.club;
        club.go(&other, "other");
        let theirs =
            rules(json!({"name": "Hội kia", "point_value_minor": 1_000, "expiry_months": 1,
            "tiers": [{"name": "Kim cương", "threshold": 300_000}]}));
        ok(club, "POST", "/loyalty/versions", "other", Some(theirs)).await;
        let bob = club.member("Bob").await;
        club.buys(bob, 400_000).await;
        club.gives(bob, 60).await;
        assert_eq!(club.seen(bob).await["tier"]["name"], "Kim cương");
        assert_eq!(club.seen(bob).await["worth_minor"], 100_000);
        let acme = club.app.merge_tenant("other", "acme", root_of(acme.id())).await.unwrap();
        club.go(&acme, "boss");
        settle(&club.app).await;
        let seen = club.seen(bob).await;
        assert_eq!((&seen["points"], &seen["worth_minor"]), (&json!(100), &json!(100_000)));
        assert_eq!((&seen["tier"], &seen["expiring_on"]), (&Value::Null, &json!("2026-09-30")));
        // Hai hồ sơ là một người: 10 điểm × 100 đ và 100 điểm × 1.000 đ, dùng được cùng lúc.
        let body = json!({"source_id": bob, "source_version": "*"});
        let sent = club.post(&format!("{API}/{ada}/merge")).token("boss").header("if-match", "*");
        assert!(sent.json(body).send().await.unwrap().status_code().is_success());
        assert_eq!(club.seen(ada).await["worth_minor"], 101_000);
        let offer = club.price(ada, 110, &[goods(1_000_000)], false).await.unwrap().unwrap();
        assert_eq!((offer.used, offer.used_minor), (110, 101_000));
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Bên nhận từng soạn một bộ quy tắc rồi xoá: coi như chưa có chương trình, nên chương trình đang chạy của bên kia sang được.
#[tokio::test]
async fn ben_nhan_tung_soan_roi_xoa() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        let other = world.club.app.tenant("other").await.unwrap();
        let write = autoxide_testkit::all_tenants(other.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, other.id()).await.unwrap();
        write.commit().await.unwrap();
        let (acme, root) = (world.acme.clone(), world.root);
        let club = &mut world.club;
        club.go(&other, "other");
        ok(club, "POST", "/loyalty/versions", "other", Some(rules(json!({})))).await;
        let bob = club.member("Bob").await;
        club.gives(bob, 100).await;
        // `acme` như chưa từng có chương trình, rồi soạn một bộ cho ngày sau và xoá đi.
        let write = acme.db().begin_write().await.unwrap();
        write.delete::<crate::loyalty::entity::Version>().exec().await.unwrap();
        write.delete::<crate::loyalty::entity::Tier>().exec().await.unwrap();
        write.delete::<crate::loyalty::entity::Program>().exec().await.unwrap();
        write.commit().await.unwrap();
        club.go(&acme, "boss");
        let later = Some(rules(json!({"starts_on": "2026-09-01"})));
        let draft = ok(club, "POST", "/loyalty/versions", "boss", later).await;
        let uri = format!("/loyalty/versions/{}", text(&draft["id"]));
        let (status, _) =
            call_at(club, "DELETE", &uri, "boss", None, Some(&text(&draft["version"]))).await;
        assert_eq!(status.as_u16(), 204);
        let acme = club.app.merge_tenant("other", "acme", root).await.unwrap();
        club.go(&acme, "boss");
        settle(&club.app).await;
        assert_eq!(club.seen(bob).await["worth_minor"], 10_000);
        assert_eq!(
            names(&ok(club, "GET", "/loyalty/versions", "boss", None).await),
            ["Hội bạn Ada"]
        );
        club.audit().await;
    })
    .await
    .unwrap();
}

/// `orders` bị tắt đúng lúc gộp: bật lại thì nó báo, và mọi đơn được khớp lại.
#[tokio::test]
async fn orders_tat_luc_gop() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        let ada = world.member_at("Ada", world.root).await;
        let moved = world.split().await;
        let order = Purchase::new(Uuid::now_v7(), unit(&moved), ada, VND, Timestamp::now());
        let part = PurchasePart::new(Uuid::now_v7(), 1_000_000, Some(Vec::new()));
        let order = order.with_parts(vec![part]).completed(Timestamp::now(), true);
        world.club.orders.set(&moved, order.clone());
        // Tắt: lượt khớp lại sau khi gộp không thấy đơn nào.
        world.merge_back(&[]).await;
        assert_eq!(world.club.points(ada).await, 0);
        world.club.orders.send(order.id, &world.acme);
        world.club.loyalty().check_orders(&world.acme).await.unwrap();
        settle(&world.club.app).await;
        assert_eq!(world.club.points(ada).await, 100);
        world.club.audit().await;
    })
    .await
    .unwrap();
}

#[path = "moving_rules.rs"]
mod rules_apart;
