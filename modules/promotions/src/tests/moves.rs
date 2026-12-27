//! Tách, gộp khi còn nhánh khác ở ngoài: người mua đã hết lượt không được thêm lượt, giới hạn gần nhất vẫn là giới hạn, đơn sống vẫn được đếm.
use autoxide_kernel::access::Principal;

use super::*;

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

struct World {
    app: TestApp,
    acme: TenantContext,
    tree: Tree,
    of_a: String,
}

async fn world(test: &TestDatabase) -> World {
    let app = builder(test)
        .tenant("acme")
        .placement("spare")
        .placement("spare2")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at(OPENING));
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::planned().plant(&acme).await;
    settle_in(&app, tree.root.as_uuid(), json!({"max_codes": 5})).await;
    let service = json!({"kind": "service"});
    let (_, of_a) = goods_at(&app, "DVA", 100_000, None, service).await;
    World { app, acme, tree, of_a }
}

impl World {
    async fn goods_of(&self, org: OrgId) -> Value {
        let (_, goods) =
            goods_at(&self.app, "DVD", 100_000, Some(org), json!({"kind": "service"})).await;
        json!({"lines": [{"variant_id": goods, "quantity": 1}]})
    }

    async fn sells(&self, who: &str, key: &str, org: OrgId, change: Value) -> i64 {
        let mut body = json!({"key": key, "org_id": org.as_uuid(), "name": "Ada Example", "phone": "0912345678",
            "lines": [{"variant_id": self.of_a, "quantity": 1}], "payment_method": "cod"});
        merge(&mut body, change);
        let made = ok(&self.app, who, "POST", "/orders", Some(body)).await;
        let seen = ok(&self.app, who, "GET", &format!("/orders/{}", id(&made)), None).await;
        minor(&seen["amounts"], "discount_minor")
    }
}

/// Tách A, tách B; gộp B về (A còn ở ngoài); gộp A về: người mua ở A đã hết lượt.
#[tokio::test]
async fn gop_mot_nhanh_khi_nhanh_khac_con_o_ngoai() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let program = runs_at(app, tree.root.as_uuid(), json!({"max_uses_per_buyer": 1})).await;
        let body = json!({"org_id": tree.a.as_uuid(), "name": "mot", "email": "mot@example.com"});
        let one = id(&ok(app, "boss", "POST", "/customers", Some(body)).await);
        assert_eq!(world.sells("boss", "1", tree.a, json!({"customer_id": one})).await, 10_000);
        assert_eq!(world.sells("boss", "1b", tree.a, json!({"customer_id": one})).await, 0);
        drain(app).await;
        app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        drain(app).await;
        app.split_tenant("acme", tree.b, "acme-b", "spare2").await.unwrap();
        drain(app).await;
        app.merge_tenant("acme-b", "acme", tree.root).await.unwrap();
        drain(app).await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(app).await;
        let again = world.sells("boss", "2", tree.a, json!({"customer_id": one})).await;
        let seen = ok(app, "boss", "GET", &format!("/promotions/programs/{program}"), None).await;
        assert_eq!(again, 0, "giới hạn 1 lượt mỗi người, nay used_count {}", seen["used_count"]);
    })
    .await
    .unwrap();
}

/// Như trên nhưng không có nhánh thứ hai: module tắt rồi bật lại (`CatchUp`) trong lúc A ở ngoài.
#[tokio::test]
async fn bat_lai_module_khi_nhanh_con_o_ngoai() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        runs_at(app, tree.root.as_uuid(), json!({"max_uses_per_buyer": 1})).await;
        let body = json!({"org_id": tree.a.as_uuid(), "name": "mot", "email": "mot@example.com"});
        let one = id(&ok(app, "boss", "POST", "/customers", Some(body)).await);
        assert_eq!(world.sells("boss", "1", tree.a, json!({"customer_id": one})).await, 10_000);
        drain(app).await;
        app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        drain(app).await;
        catch_up(app, &world.acme).await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(app).await;
        assert_eq!(world.sells("boss", "2", tree.a, json!({"customer_id": one})).await, 0);
    })
    .await
    .unwrap();
}

/// Gốc → A → A1 → C → D. Root 50%, A1 40%. Tách A1; ở khách mới đặt C 10%; tách D: nút gần nhất là C.
#[tokio::test]
async fn tang_cua_ban_chep() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let (c, d) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let write =
            autoxide_testkit::all_tenants(world.acme.database()).begin_write().await.unwrap();
        OrgTree::insert(&write, world.acme.id(), c, tree.a1, 8).await.unwrap();
        OrgTree::insert(&write, world.acme.id(), d, c, 8).await.unwrap();
        write.commit().await.unwrap();
        settle_in(app, tree.root.as_uuid(), json!({"max_percent": "50"})).await;
        settle_in(app, tree.a1.as_uuid(), json!({"max_percent": "40"})).await;
        let program =
            runs_at(app, d.as_uuid(), json!({"benefit": {"kind": "percent", "percent": "30"}}))
                .await;
        let goods = world.goods_of(d).await;
        let one = app.split_tenant("acme", tree.a1, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(one.id()));
        drain(app).await;
        settle_in_as(app, "north", c.as_uuid(), json!({"max_percent": "10"})).await;
        let uri = format!("/promotions/settings/{}", d.as_uuid());
        let before = ok(app, "north", "GET", &uri, None).await["effective"]["max_percent"].clone();
        let two = app.split_tenant("acme-a", d, "acme-d", "spare2").await.unwrap();
        app.users().set("inner", boss().in_tenant(two.id()));
        drain(app).await;
        let after = ok(app, "inner", "GET", &uri, None).await["effective"]["max_percent"].clone();
        let sold = world.sells("inner", "d1", d, goods.clone()).await;
        assert_eq!((before, after, sold), (json!("10"), json!("10"), 10_000), "{program}");
    })
    .await
    .unwrap();
}

/// Không cần tách hai lần: dời nút rồi tách một lần. Gốc → A(50%) ; đặt A1 ở tầng 3 = 50%, dời A1 lên dưới gốc, đặt C dưới A1 = 10% (tầng 3), tách D dưới C.
#[tokio::test]
async fn tang_sau_khi_doi_nut() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let unit = || OrgId::from_uuid(Uuid::now_v7());
        let (deep, c, d) = (unit(), unit(), unit());
        let write =
            autoxide_testkit::all_tenants(world.acme.database()).begin_write().await.unwrap();
        OrgTree::insert(&write, world.acme.id(), deep, tree.a1, 8).await.unwrap();
        OrgTree::insert(&write, world.acme.id(), c, deep, 8).await.unwrap();
        OrgTree::insert(&write, world.acme.id(), d, c, 8).await.unwrap();
        write.commit().await.unwrap();
        // `deep` đặt ở tầng 4.
        settle_in(app, deep.as_uuid(), json!({"max_percent": "50"})).await;
        let write =
            autoxide_testkit::all_tenants(world.acme.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, world.acme.id(), deep, tree.root, 8).await.unwrap();
        write.commit().await.unwrap();
        // `c` nay ở tầng 3.
        settle_in(app, c.as_uuid(), json!({"max_percent": "10"})).await;
        runs_at(app, d.as_uuid(), json!({"benefit": {"kind": "percent", "percent": "30"}})).await;
        let goods = world.goods_of(d).await;
        let before = world.sells("boss", "d0", d, goods.clone()).await;
        let two = app.split_tenant("acme", d, "acme-d", "spare2").await.unwrap();
        app.users().set("inner", boss().in_tenant(two.id()));
        drain(app).await;
        let after = world.sells("inner", "d1", d, goods.clone()).await;
        assert_eq!((before, after), (10_000, 10_000));
    })
    .await
    .unwrap();
}

async fn settle_in_as(app: &TestApp, who: &str, org: Uuid, change: Value) {
    let mut own = json!({"seller_name": "X", "seller_address": "1", "seller_phone": "+842800000000", "area": "VN"});
    merge(&mut own, change);
    ok(app, who, "PUT", &format!("/promotions/settings/{org}"), Some(own)).await;
}

/// Tách A rồi tách A1 khỏi A; ở khách của A đặt trần chặt hơn (5%); gộp A1 về A: bản chép cũ của gốc (20%) không được đè trần mới của A.
#[tokio::test]
async fn ban_chep_cu_de_tran_moi() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        settle_in(app, tree.root.as_uuid(), json!({"max_percent": "20"})).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(app).await;
        app.split_tenant("acme-a", tree.a1, "acme-a1", "spare2").await.unwrap();
        drain(app).await;
        settle_in_as(app, "north", tree.a.as_uuid(), json!({"max_percent": "5"})).await;
        app.merge_tenant("acme-a1", "acme-a", tree.a).await.unwrap();
        drain(app).await;
        let uri = format!("/promotions/settings/{}", tree.a1.as_uuid());
        let seen = ok(app, "north", "GET", &uri, None).await;
        assert_eq!(seen["effective"]["max_percent"], json!("5"), "{seen}");
    })
    .await
    .unwrap();
}

/// Nhánh mới có chương trình của nó; người mua có hồ sơ ở nút gốc (ở lại). Module ở khách mới tắt rồi bật: giới hạn mỗi người của tài khoản đó.
#[tokio::test]
async fn tai_khoan_mua_o_nhanh_ho_so_o_lai() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let program = runs_at(app, tree.a.as_uuid(), json!({"max_uses_per_buyer": 1})).await;
        let body =
            json!({"org_id": tree.root.as_uuid(), "name": "mot", "email": "mot@example.com"});
        let one = id(&ok(app, "boss", "POST", "/customers", Some(body)).await);
        assert_eq!(world.sells("boss", "1", tree.a, json!({"customer_id": one})).await, 10_000);
        drain(app).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        drain(app).await;
        catch_up(app, &north).await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(app).await;
        assert_eq!(
            world.sells("boss", "2", tree.a, json!({"customer_id": one})).await,
            0,
            "{program}"
        );
    })
    .await
    .unwrap();
}

/// Lệnh đặt bị cắt đúng lúc tách rồi gửi lại ở khách mới (lượt của chương trình nút trên đã lấy ở khách cũ): đơn thành thật, khách cũ nhận lệnh trả muộn, gộp về.
#[tokio::test]
async fn tra_muon_o_khach_cu_ma_don_thanh_o_khach_moi() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let program = runs_at(app, tree.root.as_uuid(), json!({"max_uses": 1})).await;
        // Đơn thật ở A, đã thành, đang giữ lượt duy nhất.
        assert_eq!(world.sells("boss", "1", tree.a, json!({})).await, 10_000);
        drain(app).await;
        let read = world.acme.db().read_latest();
        let order = read.find::<UsedOrder>().one().await.unwrap().unwrap().id;
        app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        drain(app).await;
        // Một lệnh trả tới muộn ở khách cũ (gọi lại bao nhiêu lần cũng phải an toàn).
        service(app).release_uses(&world.acme, order).await.unwrap();
        crate::jobs::check_all(&service(app), &world.acme).await.unwrap();
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(app).await;
        pass(app, Duration::from_days(1)).await;
        let seen = ok(app, "boss", "GET", &format!("/promotions/programs/{program}"), None).await;
        assert_eq!(seen["used_count"], json!(1), "đơn còn sống và còn khoản giảm");
    })
    .await
    .unwrap();
}
