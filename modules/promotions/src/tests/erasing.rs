//! Xoá dữ liệu ngay sau khi gộp hồ sơ, và lưu cài đặt trong lúc việc sau khi tách đang chạy.
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::privacy::Subject;

use super::*;
use crate::entity::Settings;

async fn named(app: &TestApp) -> Vec<String> {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let mut all = Vec::new();
    for row in read.find::<UsedOrder>().all().await.unwrap() {
        all.push(format!("order {:?} {:?}", row.customer_id, row.user_id));
    }
    for row in read.find::<Use>().all().await.unwrap() {
        all.push(format!("use {:?} {:?}", row.customer_id, row.user_id));
    }
    all.retain(|one| one.contains("Some"));
    all
}

/// `late`: event gộp hồ sơ tới lần nữa (hay lúc đó mới tới) sau khi đã xoá.
async fn erased_after_merge(test: &TestDatabase, late: bool) -> Vec<String> {
    let store = store(test).await;
    let pan = store.goods("CHAO", 100_000).await;
    let root = root(&store).as_uuid();
    store.runs(json!({})).await;
    let customer = async |name: &str| {
        let body = json!({"org_id": root, "name": name, "email": format!("{name}@example.com")});
        id(&ok(&store, "boss", "POST", "/customers", Some(body)).await)
    };
    let (one, two) = (customer("mot").await, customer("hai").await);
    let body = json!({"key": "k", "org_id": root, "customer_id": one, "phone": "0912345678", "shipping_method": store.pickup,
        "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}], "payment_method": "cod"});
    let order = ok(&store, "boss", "POST", "/orders", Some(body)).await;
    drain(&store).await;
    store.step(&order, "cancel").await;
    assert!(!named(&store).await.is_empty());
    let merge = json!({"source_id": one, "source_version": "*"});
    ok(&store, "boss", "POST", &format!("/customers/{two}/merge"), Some(merge)).await;
    let tenant = store.default_tenant();
    let subjects = store.modules().personal_data();
    subjects.subjects().erase(&tenant, &Subject::Contact(uuid(&two))).await.unwrap();
    drain(&store).await;
    if late {
        let payload = json!({"org_id": root, "customer_id": two, "merged_id": one});
        let handler = crate::people::Customers(service(&store));
        handler
            .handle(&Delivered::new(tenant, "customers", crate::people::CUSTOMER_MERGED, payload))
            .await
            .unwrap();
    }
    named(&store).await
}

#[tokio::test]
async fn erased_right_after_merge() {
    TestDatabase::run(async |test| {
        assert_eq!(erased_after_merge(test, false).await, Vec::<String>::new())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn erased_after_merge_told_again() {
    TestDatabase::run(async |test| {
        assert_eq!(erased_after_merge(test, true).await, Vec::<String>::new())
    })
    .await
    .unwrap();
}

/// Bản chép sau khi tách được dọn nhiều lần trong lúc có người lưu cài đặt ở A và ở nút gốc: cuối cùng còn một dòng, và phần vừa lưu còn đúng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settings_while_settling() {
    TestDatabase::run(async |test| {
        let app = Arc::new(builder(test).user("boss", BOSS, &everything()).build().await.unwrap());
        app.clock().set(at(OPENING));
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let (top, a) = (tree.root.as_uuid(), tree.a.as_uuid());
        settle_in(&app, top, json!({})).await;
        for round in 0..12 {
            let saves = round % 3 != 0;
            let write = tenant.db().begin_write().await.unwrap();
            write.delete::<Settings>().filter(Settings::ORG_ID.eq(a)).exec().await.unwrap();
            for (n, share) in [(0, 500), (1, 9_000)] {
                write
                    .insert(Settings {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        org_id: a,
                        home_id: Uuid::now_v7(),
                        level: -n,
                        max_percent: Some(share),
                        max_codes: None,
                        seller_name: Some("Old".to_owned()),
                        seller_address: None,
                        seller_phone: None,
                        area: None,
                        restricted_goods: "[]".to_owned(),
                        updated_at: at(OPENING),
                    })
                    .exec()
                    .await
                    .unwrap();
            }
            write.commit().await.unwrap();
            let mut tasks = Vec::new();
            for turn in 0..5u64 {
                let (app, clock) = (app.clone(), app.clock().clone());
                tasks.push(tokio::spawn(async move {
                    clock
                        .run(async {
                            tokio::time::sleep(std::time::Duration::from_millis(turn * round % 7))
                                .await;
                            let tenant = app.default_tenant();
                            match turn {
                                4 if saves => {
                                    let body = json!({"max_percent": "7"});
                                    ok(
                                        &app,
                                        "boss",
                                        "PUT",
                                        &format!("/promotions/settings/{a}"),
                                        Some(body),
                                    )
                                    .await;
                                }
                                3 => {
                                    settle_in(&app, top, json!({"max_codes": round % 5 + 1})).await
                                }
                                _ => {
                                    service(&app).settle_settings(&tenant, turn == 0).await.unwrap()
                                }
                            }
                        })
                        .await;
                }));
            }
            for task in tasks {
                task.await.unwrap();
            }
            service(&app).settle_settings(&tenant, true).await.unwrap();
            let rows = tenant
                .db()
                .read_latest()
                .find::<Settings>()
                .filter(Settings::ORG_ID.eq(a))
                .all()
                .await
                .unwrap();
            let expected = if saves { 700 } else { 500 };
            assert_eq!(
                rows.iter()
                    .map(|row| (row.home_id, row.max_percent, row.level))
                    .collect::<Vec<_>>(),
                [(a, Some(expected), 2)],
                "round {round} {rows:#?}"
            );
            assert!(rows[0].seller_name.is_none(), "{rows:#?}");
        }
    })
    .await
    .unwrap();
}
