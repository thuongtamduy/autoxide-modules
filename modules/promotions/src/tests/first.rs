//! "Đơn đầu tiên" khi lấy, trả, khớp sổ, gộp hồ sơ cùng lúc; dấu trả ở cả hai khách.
use std::collections::{BTreeMap, BTreeSet};

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn don_dau_tien_tranh_nhau() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let mut offers = Vec::new();
        for n in 0..4 {
            let (program, code) = store
                .runs_with_code(
                    &format!("F{n}AA"),
                    json!({"first_order": n < 3, "max_uses": 30}),
                    json!({"max_uses": 20}),
                )
                .await;
            offers.push((uuid(&program), uuid(&code)));
        }
        let people: Vec<(Uuid, Uuid)> = (0..3).map(|_| (Uuid::now_v7(), Uuid::now_v7())).collect();
        let root = root(&store);
        for round in 0..4 {
            let orders: Vec<Uuid> = (0..18).map(|_| Uuid::now_v7()).collect();
            let mut tasks = Vec::new();
            for (n, order) in orders.iter().copied().enumerate() {
                for turn in 0..3 {
                    let (store, clock, offers, people) =
                        (store.clone(), store.clock().clone(), offers.clone(), people.clone());
                    tasks.push(tokio::spawn(async move {
                        clock
                            .run(async {
                                let (service, tenant) = (service(&store), store.default_tenant());
                                if turn == 2 && n % 3 == 0 {
                                    return service
                                        .release_uses(&tenant, order)
                                        .await
                                        .map_err(|error| error.to_string());
                                }
                                if turn == 1 && n % 5 == 0 {
                                    return service
                                        .check_orders(&tenant, true)
                                        .await
                                        .map_err(|error| error.to_string());
                                }
                                let mut mine = offers.clone();
                                mine.rotate_left(n % 4);
                                let applied: Vec<_> = mine
                                    .iter()
                                    .take(1 + n % 4)
                                    .map(|(program, code)| {
                                        ::orders::api::AppliedDiscount::new(
                                            Some(crate::uses::reference(*program, Some(*code))),
                                            1_000,
                                            None,
                                        )
                                    })
                                    .collect();
                                let mut uses = ::orders::api::DiscountUse::new(
                                    root,
                                    autoxide_kernel::currency::Currency::VND,
                                    90_000,
                                    &applied,
                                );
                                // Cùng người: có lúc chỉ biết tài khoản, có lúc biết cả hồ sơ.
                                let (customer, user) = people[n % 3];
                                uses.customer_id = (n % 2 == 0).then_some(customer);
                                uses.user_id = Some(user);
                                match service.take_uses(&tenant, order, uses).await {
                                    Err(error) if error.code() != "promotions.offer_changed" => {
                                        Err(format!("{} {error}", error.code()))
                                    }
                                    _ => Ok(()),
                                }
                            })
                            .await
                    }));
                }
            }
            for task in tasks {
                assert_eq!(task.await.unwrap(), Ok(()));
            }
            let tenant = store.default_tenant();
            audit_tenant(&tenant).await;
            let first: BTreeSet<Uuid> = offers.iter().take(3).map(|one| one.0).collect();
            let rows = tenant.db().read_latest().find::<Use>().all().await.unwrap();
            let mut each: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
            for one in rows
                .iter()
                .filter(|one| one.status != use_status::RELEASED && first.contains(&one.program_id))
            {
                each.entry(one.user_id.unwrap()).or_default().insert(one.order_id);
            }
            assert!(!each.is_empty() || round > 0);
            assert!(each.values().all(|orders| orders.len() <= 1), "{each:?}");
            for order in orders {
                service(&store).release_uses(&tenant, order).await.unwrap();
            }
            assert_eq!(audit_tenant(&tenant).await, 0);
        }
    })
    .await
    .unwrap();
}

/// Người đã dùng ưu đãi "đơn đầu tiên" cũ ở chi nhánh A, mua ở B khi nút gốc có ưu đãi "đơn đầu tiên" mới, tự áp dụng: không được giảm, nhưng phải MUA ĐƯỢC.
#[tokio::test]
async fn nguoi_cu_van_mua_duoc_o_chi_nhanh_khac() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).build().await.unwrap();
        app.clock().set(at(OPENING));
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        settle_in(&app, tree.root.as_uuid(), json!({})).await;
        let (_, goods) = goods_at(&app, "DVA", 100_000, None, json!({"kind": "service"})).await;
        let old = runs_at(&app, tree.root.as_uuid(), json!({"first_order": true})).await;
        let body = json!({"org_id": tree.root.as_uuid(), "name": "mot", "email": "mot@example.com"});
        let one = id(&ok(&app, "boss", "POST", "/customers", Some(body)).await);
        let off = async |key: &str, org: OrgId| {
            let body = json!({"key": key, "org_id": org.as_uuid(), "phone": "0912345678", "customer_id": one,
                "lines": [{"variant_id": goods, "quantity": 1}], "payment_method": "cod"});
            let made = ok(&app, "boss", "POST", "/orders", Some(body)).await;
            minor(&get(&app, &format!("/orders/{}", id(&made))).await["amounts"], "discount_minor")
        };
        assert_eq!(off("1", tree.a).await, 10_000);
        drain(&app).await;
        ok(&app, "boss", "POST", &format!("/promotions/programs/{old}/end"), Some(json!({"reason": "other"}))).await;
        runs_at(&app, tree.root.as_uuid(), json!({"first_order": true, "title": "Ưu đãi mới"})).await;
        assert_eq!(off("2", tree.b).await, 0);
    })
    .await
    .unwrap();
}

/// Lan được xoá dữ liệu theo hồ sơ (đơn cũ không còn nêu Lan) rồi quay lại mua bằng chính tài khoản đó, khi cửa hàng có ưu đãi "đơn đầu tiên" mới.
#[tokio::test]
async fn sau_xoa_du_lieu_van_mua_duoc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let old = store.runs(json!({"first_order": true})).await;
        ok(&store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
        let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
        for step in ["confirm", "ship", "deliver"] {
            store.step(&order, step).await;
        }
        ok(
            &store,
            "boss",
            "POST",
            &format!("/promotions/programs/{old}/end"),
            Some(json!({"reason": "other"})),
        )
        .await;
        let tenant = store.default_tenant();
        let row = tenant.db().read_latest().find::<UsedOrder>().one().await.unwrap().unwrap();
        let subject = autoxide_kernel::privacy::Subject::Contact(row.customer_id.unwrap());
        store.modules().personal_data().subjects().erase(&tenant, &subject).await.unwrap();
        drain(&store).await;
        store.runs(json!({"first_order": true, "title": "Ưu đãi mới"})).await;
        store.fills("lan", &[(&pan, 1)]).await;
        let quote = store.quote("lan", None, json!({})).await;
        let order = store.order("k-moi", minor(&quote, "total_minor"));
        let (status, answer) = call(&store, "lan", "POST", "/orders/checkout", Some(order)).await;
        assert!(
            status.is_success(),
            "xem giá được giảm {} mà đặt thì: {answer}",
            quote["discount_minor"]
        );
    })
    .await
    .unwrap();
}
