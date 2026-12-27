//! Lượt dùng khi nhiều việc tranh nhau; và ai đọc được gì về mã, về người mua.
use autoxide_kernel::access::Principal;
use autoxide_kernel::privacy::Subject;

use super::*;

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

/// Tám chương trình "đơn đầu tiên", mỗi chương trình một mã; một khách đặt tám đơn cùng lúc. Chỉ một đơn là đơn đầu tiên.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn don_dau_tien_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        for n in 0..8 {
            store.runs_with_code(&format!("MOI{n}"), json!({"first_order": true}), json!({})).await;
        }
        let root = root(&store).as_uuid();
        let body = json!({"org_id": root, "name": "mot", "email": "mot@example.com"});
        let one = id(&ok(&store, "boss", "POST", "/customers", Some(body)).await);
        let tasks: Vec<_> = (0..8)
            .map(|n| {
                let (store, clock) = (store.clone(), store.clock().clone());
                let body = json!({"key": format!("k{n}"), "org_id": root, "customer_id": one, "phone": "0912345678", "shipping_method": store.pickup,
                    "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}],
                    "payment_method": "cod", "discount_codes": [format!("MOI{n}")]});
                tokio::spawn(async move { clock.run(call(&store, "boss", "POST", "/orders", Some(body))).await })
            })
            .collect();
        let mut placed = 0;
        for task in tasks {
            placed += usize::from(task.await.unwrap().0.is_success());
        }
        assert!(placed <= 1, "{placed} đơn cùng được giá của đơn đầu tiên");
    })
    .await
    .unwrap();
}

/// Người chỉ đọc được đơn thấy mã còn sống trong đơn.
#[tokio::test]
async fn doc_ma_qua_don() {
    TestDatabase::run(async |test| {
        let app =
            people(builder(test)).user("clerk", 0xc1e, &["orders.read"]).build().await.unwrap();
        let store = stock_up(app).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("VIPLAN77", json!({}), json!({"max_uses": 1})).await;
        let order = store.guest_buys(&[(&pan, 1)], typed(&["VIPLAN77"])).await;
        drain(&store).await;
        store.step(&order, "cancel").await;
        assert_eq!(call(&store, "clerk", "GET", "/promotions/codes", None).await.0.as_u16(), 403);
        let seen = ok(&store, "clerk", "GET", &format!("/orders/{}", id(&order)), None).await;
        let again = store.guest_buys(&[(&pan, 1)], typed(&["VIPLAN77"])).await;
        assert_eq!(again["discounts"].as_array().unwrap().len(), 1);
        assert!(
            !seen.to_string().contains("VIPLAN77"),
            "người không có quyền đọc mã thấy mã còn dùng được"
        );
    })
    .await
    .unwrap();
}

/// Sau khi tách, sổ đơn của khách mới còn nêu người mua; bản xuất dữ liệu cá nhân có nói tới không, và xoá có sạch không.
#[tokio::test]
async fn xuat_du_lieu_sau_tach() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "boss", boss())
            .publish_users()
            .build()
            .await
            .unwrap();
        app.clock().set(at(OPENING));
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        settle_in(&app, tree.root.as_uuid(), json!({})).await;
        let (_, goods) = goods_at(&app, "DVA", 100_000, Some(tree.a), json!({"kind": "service"})).await;
        runs_at(&app, tree.root.as_uuid(), json!({})).await;
        let body = json!({"org_id": tree.a.as_uuid(), "name": "mot", "email": "mot@example.com"});
        let one = id(&ok(&app, "boss", "POST", "/customers", Some(body)).await);
        let body = json!({"key": "1", "org_id": tree.a.as_uuid(), "phone": "0912345678", "customer_id": one,
            "lines": [{"variant_id": goods, "quantity": 1}], "payment_method": "cod"});
        ok(&app, "boss", "POST", "/orders", Some(body)).await;
        drain(&app).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        drain(&app).await;
        let subject = Subject::Contact(uuid(&one));
        let held = north.db().read_latest().find::<UsedOrder>().filter(UsedOrder::CUSTOMER_ID.eq(Some(uuid(&one)))).count().await.unwrap();
        assert_eq!(held, 1);
        let old = app.modules().personal_data().subjects().export(&acme, &subject).await.unwrap();
        let new = app.modules().personal_data().subjects().export(&north, &subject).await.unwrap();
        // Xoá ở khách mới.
        app.modules().personal_data().subjects().erase(&north, &subject).await.unwrap();
        let left = north.db().read_latest().find::<UsedOrder>().filter(UsedOrder::CUSTOMER_ID.eq(Some(uuid(&one)))).count().await.unwrap();
        assert_eq!(left, 0);
        assert!(!new["promotions"].is_null(), "module giữ một dòng về người này mà bản xuất nói không có gì; khách cũ: {}", old["promotions"]);
    })
    .await
    .unwrap();
}

/// Bỏ một mã trong lúc một đơn còn giữ lượt của nó, rồi chữ đó thành mã khác.
#[tokio::test]
async fn bo_ma_luc_dang_giu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (program, code) =
            store.runs_with_code("TET", json!({"max_uses": 2}), json!({"max_uses": 1})).await;
        let order = store.guest_buys(&[(&pan, 1)], typed(&["TET"])).await;
        ok(&store, "boss", "DELETE", &format!("/promotions/codes/{code}"), None).await;
        // Chữ đó nay là mã khác của chương trình khác.
        let (other, _) = store
            .runs_with_code(
                "TET",
                json!({"benefit": {"kind": "percent", "percent": "20"}}),
                json!({"max_uses": 1}),
            )
            .await;
        let second = store.guest_buys(&[(&pan, 1)], typed(&["tet"])).await;
        assert_eq!(minor(&store.seen(&second).await["amounts"], "discount_minor"), 20_000);
        store.step(&order, "cancel").await;
        assert_eq!((counted(&store, &program).await.0, counted(&store, &other).await.0), (0, 1));
        // Mã đã bỏ không sửa, không bật lại, không bỏ lần nữa.
        let body = Some(json!({"terms": {"active": true}}));
        refused(
            &store,
            "boss",
            "PUT",
            &format!("/promotions/codes/{code}"),
            body,
            (404, "promotions.code_not_found"),
        )
        .await;
        refused(
            &store,
            "boss",
            "DELETE",
            &format!("/promotions/codes/{code}"),
            None,
            (404, "promotions.code_not_found"),
        )
        .await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hai mươi tư đơn, mỗi đơn lấy và trả lặp lại cùng lúc với xoá tài khoản, xoá hồ sơ, bỏ mã, dừng và bật lại, job khớp sổ. Cuối cùng sổ phải đúng và không quá giới hạn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moi_thu_tranh_nhau() {
    use autoxide_kernel::event::{Delivered, EventHandler as _};
    use autoxide_kernel::privacy::{SubjectData as _, USER_DELETED};
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let mut offers = Vec::new();
        for (n, most) in [(0, 5), (1, 7), (2, 3)] {
            let (program, code) = store
                .runs_with_code(
                    &format!("M{n}AA"),
                    json!({"max_uses": most, "budget_minor": 60_000, "max_uses_per_buyer": 2}),
                    json!({"max_uses": 4, "max_uses_per_buyer": 2}),
                )
                .await;
            offers.push((uuid(&program), uuid(&code)));
        }
        let person = Uuid::now_v7();
        let users: Vec<Uuid> = (0..4).map(|_| Uuid::now_v7()).collect();
        let orders: Vec<Uuid> = (0..24).map(|_| Uuid::now_v7()).collect();
        let root = root(&store);
        let mut tasks = Vec::new();
        for (n, order) in orders.iter().copied().enumerate() {
            for turn in 0..4 {
                let (store, clock, offers, users) =
                    (store.clone(), store.clock().clone(), offers.clone(), users.clone());
                tasks.push(tokio::spawn(async move {
                    clock
                        .run(async {
                            let (service, tenant) = (service(&store), store.default_tenant());
                            if (n + turn) % 4 == 3 {
                                return service
                                    .release_uses(&tenant, order)
                                    .await
                                    .map_err(|error| error.to_string());
                            }
                            // Thứ tự nêu khác nhau ở mỗi đơn.
                            let mut mine = offers.clone();
                            mine.rotate_left(n % 3);
                            let applied: Vec<_> = mine
                                .iter()
                                .take(2 + n % 2)
                                .map(|(program, code)| {
                                    ::orders::api::AppliedDiscount::new(
                                        Some(crate::uses::reference(*program, Some(*code))),
                                        10_000,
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
                            uses.customer_id = (n % 2 == 0).then_some(person);
                            uses.user_id = Some(users[n % 4]);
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
        for turn in 0..6 {
            let (store, clock, offers, users) =
                (store.clone(), store.clock().clone(), offers.clone(), users.clone());
            tasks.push(tokio::spawn(async move {
                clock
                    .run(async {
                        let (service, tenant) = (service(&store), store.default_tenant());
                        let done = match turn {
                            0 => {
                                let payload = json!({"before": {"id": users[0]}, "after": null});
                                crate::people::People
                                    .handle(&Delivered::new(tenant, "auth", USER_DELETED, payload))
                                    .await
                            }
                            1 => {
                                crate::people::People
                                    .erase(&tenant, &Subject::Contact(person))
                                    .await
                            }
                            2 => service.check_orders(&tenant, true).await,
                            3 => service.align_uses(&tenant).await,
                            4 => {
                                service
                                    .match_buyers(&tenant, crate::people::MatchBuyers::default())
                                    .await
                            }
                            _ => {
                                let (_, code) = offers[1];
                                let (status, body) = call(
                                    &store,
                                    "boss",
                                    "DELETE",
                                    &format!("/promotions/codes/{code}"),
                                    None,
                                )
                                .await;
                                assert!(status.is_success(), "{body}");
                                Ok(())
                            }
                        };
                        done.map_err(|error| error.to_string())
                    })
                    .await
            }));
        }
        for task in tasks {
            assert_eq!(task.await.unwrap(), Ok(()));
        }
        let tenant = store.default_tenant();
        audit_tenant(&tenant).await;
        // Mọi đơn đều được trả hết thì mọi số về 0.
        for order in orders {
            service(&store).release_uses(&tenant, order).await.unwrap();
        }
        assert_eq!(audit_tenant(&tenant).await, 0);
    })
    .await
    .unwrap();
}
