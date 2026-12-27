//! Cài đặt của các nút: nút gần nhất thắng, dù ai đặt trước, dù tách hay gộp lúc nào.
use autoxide_kernel::access::Principal;

use super::*;
use crate::entity::Settings;

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

struct World {
    app: TestApp,
    acme: TenantContext,
    tree: Tree,
}

async fn world(test: &TestDatabase) -> World {
    let app = builder(test)
        .tenant("acme")
        .tenant_dedicated("other")
        .placement("spare")
        .placement("spare2")
        .placement("spare3")
        .principal_in("acme", "boss", boss())
        .principal_in("other", "them", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at(OPENING));
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::planned().plant(&acme).await;
    World { app, acme, tree }
}

/// Gốc của một khách chưa có cây.
async fn grown(tenant: &TenantContext) -> OrgId {
    let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
    write.commit().await.unwrap();
    root
}

async fn set(app: &TestApp, who: &str, org: OrgId, own: Value) {
    ok(app, who, "PUT", &format!("/promotions/settings/{}", org.as_uuid()), Some(own)).await;
}

async fn percent(app: &TestApp, who: &str, org: OrgId) -> Value {
    let seen = ok(app, who, "GET", &format!("/promotions/settings/{}", org.as_uuid()), None).await;
    seen["effective"]["max_percent"].clone()
}

async fn split(
    world: &World,
    from: &str,
    org: OrgId,
    name: &'static str,
    place: &str,
) -> TenantContext {
    let made = world.app.split_tenant(from, org, name, place).await.unwrap();
    world.app.users().set(name, boss().in_tenant(made.id()));
    made
}

/// Nút dưới đặt trước (10%), nút gốc đặt sau (50%) cùng ngày, rồi tách nút dưới nữa. Không dời nút nào.
#[tokio::test]
async fn nut_duoi_dat_truoc_nut_tren() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        set(app, "boss", tree.a, json!({"max_percent": "10"})).await;
        app.clock().advance(Duration::from_mins(5));
        set(app, "boss", tree.root, json!({"max_percent": "50"})).await;
        drain(app).await;
        let before = percent(app, "boss", tree.a1).await;
        split(&world, "acme", tree.a1, "acme-a1", "spare").await;
        let early = percent(app, "acme-a1", tree.a1).await;
        drain(app).await;
        let after = percent(app, "acme-a1", tree.a1).await;
        pass(app, Duration::from_days(1)).await;
        let later = percent(app, "acme-a1", tree.a1).await;
        assert_eq!(
            (before, early, after, later),
            (json!("10"), json!("10"), json!("10"), json!("10"))
        );
    })
    .await
    .unwrap();
}

/// Gộp liền hai lần, event của lần đầu chưa kịp chạy: A1 trước, A sau. Trần của A phải còn.
#[tokio::test]
async fn gop_lien_hai_lan() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        set(app, "boss", tree.root, json!({"max_percent": "50"})).await;
        set(app, "boss", tree.a, json!({"max_percent": "10"})).await;
        drain(app).await;
        split(&world, "acme", tree.a, "acme-a", "spare").await;
        drain(app).await;
        split(&world, "acme-a", tree.a1, "acme-a1", "spare2").await;
        drain(app).await;
        app.merge_tenant("acme-a1", "acme", tree.b).await.unwrap();
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(app).await;
        assert_eq!(percent(app, "boss", tree.a).await, json!("10"), "A mất trần của chính nó");
        let read = world.acme.db().read_latest();
        assert_eq!(
            read.find::<Settings>()
                .filter(Settings::ORG_ID.eq(tree.a.as_uuid()))
                .count()
                .await
                .unwrap(),
            1
        );
    })
    .await
    .unwrap();
}

/// Hai nhánh tách ra cùng mang bản chép của một nút, gộp liền nhau vào khách KHÁC không đặt gì: mỗi nhánh giữ trần cũ.
#[tokio::test]
async fn hai_nhanh_vao_khach_khac() {
    for wait in [true, false] {
        TestDatabase::run(async |test| {
            let world = world(test).await;
            let (app, tree) = (&world.app, &world.tree);
            set(app, "boss", tree.root, json!({"max_percent": "10"})).await;
            drain(app).await;
            split(&world, "acme", tree.a, "acme-a", "spare").await;
            split(&world, "acme", tree.b, "acme-b", "spare2").await;
            drain(app).await;
            let other = app.tenant("other").await.unwrap();
            let root = grown(&other).await;
            app.merge_tenant("acme-a", "other", root).await.unwrap();
            if wait {
                drain(app).await;
            }
            app.merge_tenant("acme-b", "other", root).await.unwrap();
            drain(app).await;
            let seen = (percent(app, "them", tree.a).await, percent(app, "them", tree.b).await);
            assert_eq!(seen, (json!("10"), json!("10")), "wait {wait}");
        })
        .await
        .unwrap();
    }
}

/// Trần ở khách nhận tạm thời: sau khi gộp mà event chưa tới, trong lúc đó trần nào có hiệu lực.
#[tokio::test]
async fn doc_truoc_khi_event_toi() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        set(app, "boss", tree.root, json!({"max_percent": "50"})).await;
        drain(app).await;
        split(&world, "acme", tree.a, "acme-a", "spare").await;
        drain(app).await;
        let other = app.tenant("other").await.unwrap();
        let root = grown(&other).await;
        set(app, "them", root, json!({"max_percent": "5"})).await;
        app.merge_tenant("acme-a", "other", root).await.unwrap();
        drain(app).await;
        assert_eq!(percent(app, "them", tree.a).await, json!("5"));
        // Hai lệnh đặt lại liền nhau với phiên bản cũ: lệnh sau 412.
        let uri = format!("/promotions/settings/{}", tree.a.as_uuid());
        let seen = ok(app, "them", "GET", &uri, None).await;
        let version = text(&seen["version"]);
        let one =
            call_at(app, "them", "PUT", &uri, &version, Some(json!({"max_percent": "4"}))).await;
        let two =
            call_at(app, "them", "PUT", &uri, &version, Some(json!({"max_percent": "90"}))).await;
        assert_eq!((one.0.as_u16(), two.0.as_u16()), (200, 412));
    })
    .await
    .unwrap();
}

/// Tách hai nhánh của cùng khách vào CÙNG một database, gốc đã khai thương nhân như mọi cửa hàng phải làm.
async fn hai_nhanh_mot_database(own: bool) -> Result<(), String> {
    let mut result = Ok(());
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        if own {
            set(app, "boss", tree.root, json!({"seller_name": "X"})).await;
        }
        drain(app).await;
        split(&world, "acme", tree.a, "acme-a", "spare").await;
        drain(app).await;
        result = app
            .split_tenant("acme", tree.b, "acme-b", "spare")
            .await
            .map(drop)
            .map_err(|e| e.to_string());
    })
    .await
    .unwrap();
    result
}

#[tokio::test]
async fn hai_nhanh_mot_database_khong_cai_dat() {
    assert_eq!(hai_nhanh_mot_database(false).await, Ok(()));
}

#[tokio::test]
async fn hai_nhanh_mot_database_co_cai_dat() {
    assert_eq!(hai_nhanh_mot_database(true).await, Ok(()));
}

/// Việc hằng ngày chạy cho mọi khách, và đánh lại số tầng đã sai (nút vừa dời).
#[tokio::test]
async fn tang_sau_mot_ngay() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        set(app, "boss", tree.a, json!({"max_percent": "10"})).await;
        app.clock().advance(Duration::from_mins(5));
        settle_in(app, tree.root.as_uuid(), json!({"max_percent": "50"})).await;
        let mut seen = Vec::new();
        let db = world.acme.db();
        for _ in 0..2 {
            let write = db.begin_write().await.unwrap();
            let wrong = write.update::<Settings>().set(Settings::LEVEL, 7);
            wrong.filter(Settings::LEVEL.gt(0)).exec().await.unwrap();
            write.commit().await.unwrap();
            pass(app, Duration::from_hours(23)).await;
            let rows = db.read_latest().find::<Settings>().all().await.unwrap();
            let mut rows: Vec<(i32, Option<i32>)> =
                rows.iter().map(|row| (row.level, row.max_percent)).collect();
            rows.sort_unstable();
            seen.push(rows);
        }
        assert_eq!(seen, vec![vec![(1, Some(5000)), (2, Some(1000))]; 2]);
    })
    .await
    .unwrap();
}

/// Nút giữa đặt SAU nút dưới nó: gốc 50, A1 10, rồi A 40; tách một nút dưới A1.
#[tokio::test]
async fn nut_giua_dat_sau() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let deep = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(world.acme.database()).begin_write().await.unwrap();
        OrgTree::insert(&write, world.acme.id(), deep, tree.a1, 8).await.unwrap();
        write.commit().await.unwrap();
        settle_in(app, tree.root.as_uuid(), json!({"max_percent": "50"})).await;
        app.clock().advance(Duration::from_mins(5));
        set(app, "boss", tree.a1, json!({"max_percent": "10"})).await;
        app.clock().advance(Duration::from_mins(5));
        set(app, "boss", tree.a, json!({"max_percent": "40"})).await;
        let program = json!({"benefit": {"kind": "percent", "percent": "30"}});
        runs_at(app, deep.as_uuid(), program).await;
        let (_, goods) = goods_at(app, "DVD", 100_000, Some(deep), json!({"kind": "service"})).await;
        let sells = async |who: &str, key: &str| {
            let body = json!({"key": key, "org_id": deep.as_uuid(), "name": "Ada Example", "phone": "0912345678",
                "lines": [{"variant_id": goods, "quantity": 1}], "payment_method": "cod"});
            let made = ok(app, who, "POST", "/orders", Some(body)).await;
            minor(&ok(app, who, "GET", &format!("/orders/{}", id(&made)), None).await["amounts"], "discount_minor")
        };
        let before = sells("boss", "1").await;
        split(&world, "acme", deep, "acme-deep", "spare").await;
        drain(app).await;
        let after = sells("acme-deep", "2").await;
        assert_eq!((before, after), (10_000, 10_000), "trần 10% của nút gần nhất phải còn");
    })
    .await
    .unwrap();
}

/// Mười lệnh đặt lần đầu cùng lúc, cùng phiên bản: đúng một lệnh thắng, đúng một dòng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dat_cung_luc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(people(builder(test)).build().await.unwrap());
        app.clock().set(at(OPENING));
        let uri = format!("/promotions/settings/{}", root(&app).as_uuid());
        for round in 0..3 {
            let seen = ok(&app, "boss", "GET", &uri, None).await;
            let version = text(&seen["version"]);
            let tasks: Vec<_> = (1..11)
                .map(|n| {
                    let (app, clock, uri, version) =
                        (app.clone(), app.clock().clone(), uri.clone(), version.clone());
                    let body = json!({"max_percent": n.to_string()});
                    tokio::spawn(async move {
                        clock
                            .run(call_at(&app, "boss", "PUT", &uri, &version, Some(body)))
                            .await
                            .0
                            .as_u16()
                    })
                })
                .collect();
            let mut codes = Vec::new();
            for task in tasks {
                codes.push(task.await.unwrap());
            }
            codes.sort_unstable();
            assert_eq!(codes[0], 200, "{codes:?}");
            assert!(codes[1..].iter().all(|code| *code == 412), "{round} {codes:?}");
        }
        assert_eq!(
            app.default_tenant().db().read_latest().find::<Settings>().count().await.unwrap(),
            1
        );
    })
    .await
    .unwrap();
}
