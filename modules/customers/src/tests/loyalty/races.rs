//! Tranh nhau: nhiều đơn cùng một số dư, tin về một đơn tới cùng lúc, gộp hồ sơ giữa chừng, cùng một lệnh gửi nhiều lần.

use super::*;

const AT_ONCE: usize = 6;

/// Chạy mọi việc cùng lúc, trả kết quả theo thứ tự. Việc mới không thừa hưởng đồng hồ của test, phải đưa vào.
async fn all_at_once<T: Send + 'static, W>(club: &Club, works: Vec<W>) -> Vec<T>
where
    W: Future<Output = T> + Send + 'static,
{
    let run = |work: W| {
        let clock = club.clock().clone();
        tokio::spawn(async move { clock.run(work).await })
    };
    let tasks: Vec<_> = works.into_iter().map(run).collect();
    let mut found = Vec::new();
    for task in tasks {
        found.push(task.await.unwrap());
    }
    found
}

/// Sáu đơn, mỗi đơn 100 điểm, số dư 250: đúng hai đơn lấy được, dù cả sáu đều đã thấy giá có trừ điểm.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_don_mot_so_du() {
    TestDatabase::run(async |test| {
        let club = Arc::new(club(test).await);
        let ada = club.member("Ada").await;
        club.gives(ada, 250).await;
        let works = (0..AT_ONCE).map(|_| {
            let club = club.clone();
            async move {
                club.places(ada, &[goods(100_000)], 100)
                    .await
                    .map_err(|error| error.code().to_owned())
            }
        });
        let found = all_at_once(&club, works.collect()).await;
        assert_eq!(found.iter().filter(|one| one.is_ok()).count(), 2, "{found:?}");
        for error in found.iter().filter_map(|one| one.as_ref().err()) {
            assert!(
                ["customers.points_changed", "customers.points_not_usable"]
                    .contains(&error.as_str()),
                "{error}"
            );
        }
        assert_eq!(club.points(ada).await, 50);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Cùng một đơn: lệnh lấy, lệnh bỏ, tin hoàn tất, tin huỷ tới cùng lúc, nhiều lần. Kết cục chỉ tuỳ vào đơn, không tuỳ ai tới trước.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tin_ve_mot_don_toi_cung_luc() {
    TestDatabase::run(async |test| {
        let club = Arc::new(club(test).await);
        for round in 0..4 {
            let ada = club.member("Ada").await;
            club.gives(ada, 100).await;
            let order = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
            let cancelled = round % 2 == 0;
            let purchase = club.orders.get(order);
            let purchase = if cancelled {
                purchase.cancelled()
            } else {
                purchase.completed(Timestamp::now(), true)
            };
            club.orders.set(&club.here, purchase);
            let works = (0..AT_ONCE).map(|at| {
                let club = club.clone();
                async move {
                    match at % 3 {
                        0 => club.loyalty().drop_order(&club.here, order).await.unwrap(),
                        1 => club.reconcile().await,
                        _ => club.told(order).await,
                    }
                }
            });
            all_at_once(&club, works.collect()).await;
            club.told(order).await;
            assert_eq!(club.points(ada).await, if cancelled { 100 } else { 99 }, "round {round}");
            club.audit().await;
        }
    })
    .await
    .unwrap();
}

/// Lấy và bỏ cùng một lần đặt cùng lúc: hoặc lấy rồi trả, hoặc không bao giờ lấy; không điểm nào kẹt lại.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lay_va_bo_cung_luc() {
    TestDatabase::run(async |test| {
        let club = Arc::new(club(test).await);
        let ada = club.member("Ada").await;
        club.gives(ada, 100).await;
        for _ in 0..6 {
            let purchase =
                Purchase::new(Uuid::now_v7(), unit(&club.here), ada, VND, Timestamp::now());
            let works = (0..4).map(|at| {
                let (club, purchase) = (club.clone(), purchase.clone());
                async move {
                    let spent = Some(PointsSpent { points: 60, amount_minor: 6_000 });
                    if at % 2 == 0 {
                        drop(club.loyalty().open_order(&club.here, &purchase, spent).await);
                    } else {
                        club.loyalty().drop_order(&club.here, purchase.id).await.unwrap();
                    }
                }
            });
            all_at_once(&club, works.collect()).await;
            assert_eq!(club.points(ada).await, 100);
        }
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Gộp hai hồ sơ trong lúc cả hai đang mua, tích, trả hàng: tổng điểm cuối cùng đúng như làm lần lượt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gop_ho_so_giua_chung() {
    TestDatabase::run(async |test| {
        let club = Arc::new(club(test).await);
        for round in 0..8 {
            let (old, new) = (club.member("Ada cũ").await, club.member("Ada").await);
            club.gives(old, 100).await;
            club.gives(new, 100).await;
            let mut open = Vec::new();
            for who in [old, new] {
                open.push(club.places(who, &[goods(1_000_000)], 50).await.unwrap());
            }
            let works = (0..5).map(|at| {
                let (club, open) = (club.clone(), open.clone());
                async move {
                    match at {
                        0 | 1 => club.completes(open[at]).await,
                        2 => {
                            let body = json!({"source_id": old, "source_version": "*"});
                            let sent = club.post(&format!("{API}/{new}/merge")).token("boss");
                            let sent =
                                sent.header("if-match", "*").json(body).send().await.unwrap();
                            assert!(sent.status_code().is_success(), "{}", sent.text());
                        }
                        _ => {
                            let who = [old, new][at - 3];
                            // Lệnh này được phép thua: hồ sơ vừa gộp đi giữa hai bước.
                            if let Ok(id) = club.places(who, &[goods(10_000)], 10).await {
                                club.cancels(id).await;
                            }
                        }
                    }
                }
            });
            all_at_once(&club, works.collect()).await;
            for id in open {
                club.told(id).await;
            }
            assert_eq!(club.points(new).await, 2 * (100 - 50 + 99), "round {round}");
            club.audit().await;
        }
    })
    .await
    .unwrap();
}

/// Cùng một lệnh điều chỉnh, cùng một file số dư, cùng một lời tham gia gửi nhiều lần cùng lúc: vào đúng một lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gui_lap_cung_luc() {
    TestDatabase::run(async |test| {
        let club = Arc::new(club(test).await);
        let ada = customer(&club, "boss", json!({"name": "Ada"})).await;
        let same = async |uri: String, body: Value| {
            let works = (0..AT_ONCE).map(|_| {
                let (club, uri, body) = (club.clone(), uri.clone(), body.clone());
                async move { ok(&club, "POST", &uri, "boss", Some(body)).await }
            });
            all_at_once(&club, works.collect()).await
        };
        let joined = same(format!("/{ada}/membership"), json!({"agreed": true})).await;
        assert!(joined.iter().all(|one| one["points"] == 0));
        let body = json!({"key": "k1", "points": 70, "reason": "goodwill", "note": "x"});
        let lines = same(format!("/{ada}/points"), body).await;
        assert!(lines.iter().all(|line| line["id"] == lines[0]["id"]), "{lines:?}");
        let file = json!({"csv": format!("customer,points\n{ada},30"), "key": "f1", "note": "x"});
        let outcomes = same("/points/import".to_owned(), file).await;
        assert_eq!(outcomes.iter().map(|one| one["added"].as_i64().unwrap()).sum::<i64>(), 1);
        assert_eq!(club.points(uuid(&ada)).await, 100);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Hai người cùng soạn quy tắc cho một ngày: một bản vào, bản kia được nói vì sao.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_soan_quy_tac_mot_ngay() {
    TestDatabase::run(async |test| {
        let club = Arc::new(open(test).await);
        for day in ["2026-08-20", "2026-09-01"] {
            let works = (0..AT_ONCE).map(|_| {
                let club = club.clone();
                async move {
                    let body = Some(rules(json!({ "starts_on": day })));
                    call(&club, "POST", "/loyalty/versions", "boss", body).await
                }
            });
            let found = all_at_once(&club, works.collect()).await;
            let made = found.iter().filter(|(status, _)| status.as_u16() == 201).count();
            assert_eq!(made, 1, "{found:?}");
            assert!(found.iter().all(|(status, _)| status.as_u16() < 500), "{found:?}");
        }
        assert_eq!(
            ok(&club, "GET", "/loyalty/versions", "boss", None).await.as_array().unwrap().len(),
            2
        );
    })
    .await
    .unwrap();
}
