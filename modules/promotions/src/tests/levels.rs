//! Cài đặt của các nút: nút gần nhất thắng, dù ai đặt trước.
use super::*;
use crate::entity::Settings;

async fn set(app: &TestApp, org: OrgId, own: Value) {
    ok(app, "boss", "PUT", &format!("/promotions/settings/{}", org.as_uuid()), Some(own)).await;
}

/// Nút dưới đặt trước (10%), nút gốc đặt sau (50%).
#[tokio::test]
async fn nut_duoi_dat_truoc_nut_tren() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).build().await.unwrap();
        app.clock().set(at(OPENING));
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        set(&app, tree.a, json!({"max_percent": "10"})).await;
        app.clock().advance(Duration::from_mins(5));
        set(&app, tree.root, json!({"max_percent": "50"})).await;
        for (org, most) in [(tree.a1, "10"), (tree.a, "10"), (tree.b, "50")] {
            let seen = get(&app, &format!("/promotions/settings/{}", org.as_uuid())).await;
            assert_eq!(seen["effective"]["max_percent"], json!(most), "{seen}");
        }
    })
    .await
    .unwrap();
}

/// Nút giữa đặt SAU nút dưới nó: gốc 50, A1 10, rồi A 40; bán ở một nút dưới A1.
#[tokio::test]
async fn nut_giua_dat_sau() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).build().await.unwrap();
        app.clock().set(at(OPENING));
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let deep = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::insert(&write, tenant.id(), deep, tree.a1, 8).await.unwrap();
        write.commit().await.unwrap();
        settle_in(&app, tree.root.as_uuid(), json!({"max_percent": "50"})).await;
        for (org, most) in [(tree.a1, "10"), (tree.a, "40")] {
            app.clock().advance(Duration::from_mins(5));
            set(&app, org, json!({"max_percent": most})).await;
        }
        let program = json!({"benefit": {"kind": "percent", "percent": "30"}});
        runs_at(&app, deep.as_uuid(), program).await;
        let (_, goods) = goods_at(&app, "DVD", 100_000, Some(deep), json!({"kind": "service"})).await;
        let body = json!({"key": "1", "org_id": deep.as_uuid(), "name": "Ada Example", "phone": "0912345678",
            "lines": [{"variant_id": goods, "quantity": 1}], "payment_method": "cod"});
        let made = ok(&app, "boss", "POST", "/orders", Some(body)).await;
        let seen = get(&app, &format!("/orders/{}", id(&made))).await;
        assert_eq!(minor(&seen["amounts"], "discount_minor"), 10_000, "trần 10% của nút gần nhất");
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
