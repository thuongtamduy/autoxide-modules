//! Ghi đồng thời, trên cả hai database: nhiều bên giành món cuối, giữ và điều chỉnh cùng lúc, nhả hết hạn cùng lúc với trừ, cùng một khoá gọi nhiều lần,
//! nhiều đơn nhiều món khoá chéo nhau. Sau mỗi vòng soát lại cả sổ.

use std::future::Future;

use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;

use self::kit::Storage;
use super::*;
use crate::api::{HoldStatus, ReturnRequest};
use crate::entity::Warehouse;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

/// Chạy mọi việc cùng lúc trên nhiều luồng thật.
pub(super) async fn together<T: Send + 'static>(
    works: impl IntoIterator<Item = impl Future<Output = T> + Send + 'static>,
) -> Vec<T> {
    let tasks: Vec<_> = works.into_iter().map(tokio::spawn).collect();
    let mut answers = Vec::new();
    for task in tasks {
        answers.push(task.await.unwrap());
    }
    answers
}

/// Một lệnh giữ, sở hữu mọi thứ nó cần.
fn holding(
    app: &TestApp,
    key: String,
    lines: Vec<Quantity>,
    until: Option<Timestamp>,
) -> impl Future<Output = Result<Held, Error>> + Send + use<> {
    let (inventory, tenant, org) = (orders(app), app.default_tenant(), root(app));
    let clock = app.clock().clone();
    async move {
        let mut request = HoldRequest::new(named(&key), org, &lines);
        request.until = until;
        clock.run(inventory.hold(&tenant, Actor::system(), request)).await
    }
}

fn won(answers: &[Result<Held, Error>]) -> usize {
    let held = answers.iter().filter(|one| matches!(one.as_ref().unwrap(), Held::Held(_)));
    held.count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mon_cuoi_chi_mot_ben_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        for round in 0..5 {
            post(&app, receipt(&house, &pan, 1)).await;
            let works = (0..12)
                .map(|n| holding(&app, format!("orders:{round}-{n}"), vec![of(&pan, 1)], None));
            let answers = together(works).await;
            assert_eq!(won(&answers), 1, "vòng {round}: {answers:?}");
            assert_eq!(numbers(&app, &house, &pan).await, (round + 1, round + 1, 0));
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Nhiều hơn một món, số lượng khác nhau, có lô: tổng giữ được không bao giờ quá số có.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_don_khong_qua_so_co() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let near = warehouse(&app, "GAN", json!({"priority": 1})).await;
        let far = warehouse(&app, "XA", json!({"priority": 2})).await;
        let (pan, milk) = (goods(&app, "CHAO").await, milk(&app, "SUA").await);
        for house in [&near, &far] {
            post(&app, receipt(house, &pan, 7)).await;
            post(&app, lot_receipt(house, &milk, 4, "A", "2098-01-01")).await;
            post(&app, lot_receipt(house, &milk, 4, "B", "2099-01-01")).await;
        }
        // Thứ tự dòng ngược nhau giữa đơn chẵn và lẻ: không được khoá chéo thành deadlock.
        let works = (0..16).map(|n| {
            let mut lines = vec![of(&pan, 1 + n % 3), of(&milk, 1 + n % 4)];
            if n % 2 == 1 {
                lines.reverse();
            }
            holding(&app, format!("orders:{n}"), lines, None)
        });
        let answers = together(works).await;
        assert!(won(&answers) >= 3, "{answers:?}");
        for (variant, total) in [(&pan, 14), (&milk, 16)] {
            let (a, b) = (numbers(&app, &near, variant).await, numbers(&app, &far, variant).await);
            assert!(a.2 >= 0 && b.2 >= 0 && a.0 + b.0 == total, "{a:?} {b:?}");
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_khoa_goi_nhieu_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 50)).await;
        for round in 0..3 {
            let key = format!("orders:{round}");
            let works = (0..8).map(|_| holding(&app, key.clone(), vec![of(&pan, 3)], None));
            let answers = together(works).await;
            assert_eq!(won(&answers), 8);
            assert_eq!(numbers(&app, &house, &pan).await.1, 3);
            // Trừ nhiều lần cùng lúc, rồi hoàn nhiều lần cùng một khoá: mỗi thứ đúng một lần.
            let commit = || {
                let (inventory, tenant, key) = (orders(&app), tenant.clone(), key.clone());
                async move {
                    inventory.commit(&tenant, Actor::system(), named(&key)).await.unwrap().status
                }
            };
            let answers = together((0..6).map(|_| commit())).await;
            assert!(answers.iter().all(|status| *status == HoldStatus::Committed));
            let back = || {
                let (inventory, tenant, key) = (orders(&app), tenant.clone(), key.clone());
                let lines = [of(&pan, 2)];
                async move {
                    let own = format!("{key}:back");
                    let request = ReturnRequest::new(&own, named(&key), &lines);
                    inventory.take_back(&tenant, Actor::system(), request).await.unwrap()
                }
            };
            together((0..6).map(|_| back())).await;
            assert_eq!(
                numbers(&app, &house, &pan).await,
                (50 - i64::from(round + 1), 0, 50 - i64::from(round + 1))
            );
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hoàn bằng nhiều khoá khác nhau cùng lúc: tổng không quá số đã xuất.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hoan_khong_qua_so_da_xuat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 5)).await;
        hold(&app, "orders:1", &[of(&pan, 5)]).await;
        orders(&app).commit(&tenant, Actor::system(), named("orders:1")).await.unwrap();
        let works = (0..8).map(|n| {
            let (inventory, tenant, lines) = (orders(&app), tenant.clone(), [of(&pan, 2)]);
            async move {
                let key = format!("orders:1:{n}");
                let request = ReturnRequest::new(&key, named("orders:1"), &lines);
                inventory.take_back(&tenant, Actor::system(), request).await.is_ok()
            }
        });
        assert_eq!(together(works).await.into_iter().filter(|ok| *ok).count(), 2);
        assert_eq!(numbers(&app, &house, &pan).await, (4, 0, 4));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Giữ và điều chỉnh giảm cùng lúc: hoặc đơn giữ được, hoặc phiếu điều chỉnh qua, không bao giờ cả hai khi hàng không đủ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn giu_va_dieu_chinh_cung_luc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        for round in 0..6 {
            let (on_hand, reserved, _) =
                if round == 0 { (0, 0, 0) } else { numbers(&app, &house, &pan).await };
            // Đưa về đúng 5 bán được.
            post(&app, receipt(&house, &pan, 5 - (on_hand - reserved))).await;
            let holds = (0..4).map(|n| {
                let work = holding(&app, format!("orders:{round}-{n}"), vec![of(&pan, 2)], None);
                tokio::spawn(
                    async move { usize::from(matches!(work.await.unwrap(), Held::Held(_))) },
                )
            });
            let cuts = (0..4).map(|_| {
                let (app, body) = (app.clone(), adjustment(&house, &pan, -2));
                tokio::spawn(async move {
                    let (status, answer) =
                        call(&app, "ada", "POST", "/inventory/movements", "*", Some(body)).await;
                    if status != StatusCode::CREATED {
                        // Phiếu khác vừa lấy hết hàng, hay đơn vừa giữ phần còn lại.
                        let known = ["inventory.held_for_orders", "inventory.not_on_hand"];
                        assert!(known.contains(&answer["code"].as_str().unwrap()), "{answer}");
                    }
                    usize::from(status == StatusCode::CREATED)
                })
            });
            let tasks: Vec<_> = holds.chain(cuts).collect();
            let mut passed = 0;
            for task in tasks {
                passed += task.await.unwrap();
            }
            assert_eq!(passed, 2, "vòng {round}");
            assert_eq!(numbers(&app, &house, &pan).await.2, 1);
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Lượt nhả hết hạn chạy song song với lệnh trừ: mỗi lần giữ đi đúng một đường.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nha_het_han_va_tru_cung_luc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let start = Timestamp::parse_rfc3339("2026-06-01T03:00:00Z").unwrap();
        app.clock().set(start);
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 200)).await;
        let mut gone = 0;
        for round in 0..4 {
            let now = start + Duration::from_mins(round * 20);
            app.clock().set(now);
            let until = Some(now + Duration::from_mins(5));
            for n in 0..8 {
                let held =
                    holding(&app, format!("orders:{round}-{n}"), vec![of(&pan, 1)], until).await;
                assert_eq!(won(&[held]), 1);
            }
            app.clock().set(now + Duration::from_mins(10));
            let commits = (0..8).map(|n| {
                let (inventory, tenant) = (orders(&app), tenant.clone());
                let clock = app.clock().clone();
                async move {
                    let key = format!("orders:{round}-{n}");
                    clock.run(inventory.commit(&tenant, Actor::system(), named(&key))).await
                }
            });
            let commits: Vec<_> = commits.map(tokio::spawn).collect();
            // Hai lượt nhả cùng lúc, như hai máy.
            let (first, second) = tokio::join!(app.run_jobs(), app.run_jobs());
            first.unwrap();
            second.unwrap();
            for commit in commits {
                match commit.await.unwrap() {
                    Ok(hold) => {
                        assert_eq!(hold.status, HoldStatus::Committed);
                        gone += 1;
                    }
                    Err(error) => assert_eq!(error.code(), "inventory.hold_closed"),
                }
            }
            drain(&app).await;
            assert_eq!(numbers(&app, &house, &pan).await, (200 - gone, 0, 200 - gone));
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Nhận và huỷ một phiếu chuyển cùng lúc: hàng về đúng một nơi, đúng một lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhan_va_huy_phieu_chuyen_cung_luc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let (from, to) = (warehouse(&app, "A", json!({})).await, warehouse(&app, "B", json!({})).await);
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&from, &pan, 40)).await;
        for round in 0..5 {
            let body = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 2}]});
            let sent = id(&ok(&app, "ada", "POST", "/transfers", Some(body)).await);
            let works = (0..6).map(|n| {
                let (app, sent) = (app.clone(), sent.clone());
                async move {
                    let (command, body) = if n % 2 == 0 { ("receive", Some(json!({}))) } else { ("cancel", None) };
                    let uri = format!("/inventory/transfers/{sent}/{command}");
                    call(&app, "ada", "POST", &uri, "*", body).await.0 == StatusCode::OK
                }
            });
            assert_eq!(together(works).await.into_iter().filter(|ok| *ok).count(), 1, "vòng {round}");
            let there = call(&app, "ada", "GET", &format!("/inventory/warehouses/{to}/stock/{pan}"), "*", None).await.1;
            let there = there["data"]["on_hand"].as_i64().unwrap_or(0);
            assert_eq!(numbers(&app, &from, &pan).await.0 + there, 40);
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hai lệnh cùng lập dòng tồn đầu tiên, và hai kho cùng xin một mã.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dong_dau_tien_va_ma_kho() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let house = warehouse(&app, "K1", json!({})).await;
        for round in 0..4 {
            let (pan, lid) =
                (goods(&app, &format!("C{round}")).await, goods(&app, &format!("V{round}")).await);
            let works =
                (0..6).map(|n| {
                    let mut body = receipt(&house, &pan, 1);
                    let other = json!({"variant_id": lid, "quantity": 1});
                    body["lines"].as_array_mut().unwrap().insert(n % 2, other);
                    let app = app.clone();
                    async move {
                        call(&app, "ada", "POST", "/inventory/movements", "*", Some(body)).await.0
                    }
                });
            assert!(together(works).await.iter().all(|status| *status == StatusCode::CREATED));
            assert_eq!(numbers(&app, &house, &pan).await.0, 6);
            assert_eq!(numbers(&app, &house, &lid).await.0, 6);
            let root = root(&app).as_uuid();
            let works = (0..4).map(|_| {
                let body = json!({"code": format!("m{round}"), "name": "x", "org_id": root});
                let app = app.clone();
                async move {
                    call(&app, "ada", "POST", "/inventory/warehouses", "*", Some(body)).await.0
                }
            });
            let made = together(works).await;
            assert_eq!(made.iter().filter(|status| **status == StatusCode::CREATED).count(), 1);
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Nhiều lần giữ khác nhau hoàn cùng lúc bằng một khoá: khoá hoàn là riêng của từng lần giữ, nên không lần nào mất.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mot_khoa_hoan_hai_lan_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 20)).await;
        for round in 0..4 {
            for n in 0..4 {
                let key = format!("orders:{round}-{n}");
                hold(&app, &key, &[of(&pan, 1)]).await;
                orders(&app).commit(&tenant, Actor::system(), named(&key)).await.unwrap();
            }
            let works = (0..4).map(|n| {
                let (inventory, tenant, lines) = (orders(&app), tenant.clone(), [of(&pan, 1)]);
                async move {
                    let (key, hold) = (format!("returns:{round}"), format!("orders:{round}-{n}"));
                    let request = ReturnRequest::new(&key, named(&hold), &lines);
                    let answer = inventory.take_back(&tenant, Actor::system(), request).await;
                    answer.map_or_else(|error| error.code().to_owned(), |_| "ok".to_owned())
                }
            });
            assert_eq!(together(works).await, ["ok"; 4]);
        }
        assert_eq!(numbers(&app, &house, &pan).await.0, 20);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Quản lý thu hẹp phạm vi phục vụ của kho ĐÚNG LÚC một nơi bán khác đang giữ hàng ở đó: lệnh giữ chờ khoá kho xong phải xét lại, không lấy hàng của
/// kho vừa thôi phục vụ mình.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thu_hep_pham_vi_dung_luc_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let pan = goods(&app, "CHAO").await;
        for (round, change) in ["own_unit", "units_below"].into_iter().enumerate() {
            let more = json!({"org_id": tree.b.as_uuid(), "serves": "everyone"});
            let house = warehouse(&app, &format!("B{round}"), more).await;
            post(&app, receipt(&house, &pan, 5)).await;
            let admin = tenant.db().begin_write().await.unwrap();
            let update = admin.update::<Warehouse>().set(Warehouse::SERVES, change.to_owned());
            update.filter(Warehouse::ID.eq(uuid(&house))).exec().await.unwrap();
            // Nơi bán ở nhánh A: lúc hỏi, kho B còn ghi là phục vụ mọi nơi.
            let (inventory, shop, lines) = (orders(&app), tenant.clone(), [of(&pan, 1)]);
            let holding = tokio::spawn(async move {
                let id = format!("late-{round}");
                let request = HoldRequest::new(HoldKey::new("orders", &id), tree.a, &lines);
                inventory.hold(&shop, Actor::system(), request).await
            });
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            admin.commit().await.unwrap();
            let answer = holding.await.unwrap().unwrap();
            assert!(matches!(answer, Held::Short(_)), "{change}: {answer:?}");
            assert_eq!(numbers(&app, &house, &pan).await, (5, 0, 5));
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// File nhập khoá dòng tồn theo thứ tự ID, không theo thứ tự dòng trong file: đang chờ dòng đầu thì chưa giữ dòng nào khác, nên không chờ vòng tròn với
/// lệnh giữ nhiều món.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhap_file_khoa_theo_thu_tu() {
    TestDatabase::run(async |test| {
        let storage: Arc<dyn Storage> = Arc::new(autoxide_testkit::MemoryStorage::new());
        let app =
            builder(test).publish_users().provide::<dyn Storage>(storage).build().await.unwrap();
        let app = Arc::new(app);
        let house = warehouse(&app, "K1", json!({})).await;
        let mut csv = String::new();
        for n in 0..6 {
            let pan = goods(&app, &format!("CHAO-{n}")).await;
            post(&app, receipt(&house, &pan, 9)).await;
            csv = format!("K1,CHAO-{n},7\n{csv}");
        }
        let uri = "/api/v1/kernel/imports?importer=inventory.stock_count&dry_run=false";
        let csv = format!("warehouse,sku,counted\n{csv}");
        let made = app.post(uri).token("ada").bytes(csv.into_bytes()).send().await.unwrap();
        assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());

        let tenant = app.default_tenant();
        let stocks = tenant.db().read_latest().find::<Stock>().order_asc(Stock::ID).all().await;
        let ids: Vec<Uuid> = stocks.unwrap().into_iter().map(|stock| stock.id).collect();
        let shop = tenant.db().begin_write().await.unwrap();
        let lock = async |id: Uuid| {
            shop.find::<Stock>().filter(Stock::ID.eq(id)).for_update().one().await.unwrap().unwrap()
        };
        lock(ids[0]).await;
        let working = app.clone();
        let importing = tokio::spawn(async move { drain(&working).await });
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        // Ngắn hơn thời gian PostgreSQL chờ rồi mới phát hiện deadlock (1 giây): chờ ở đây là file nhập đã giữ dòng sau trước dòng đầu.
        for id in &ids[1..] {
            let free = tokio::time::timeout(std::time::Duration::from_millis(400), lock(*id));
            free.await.expect("file nhập đang giữ dòng này trong lúc chờ dòng đầu");
        }
        shop.commit().await.unwrap();
        importing.await.unwrap();
        let read = tenant.db().read_latest();
        for stock in read.find::<Stock>().all().await.unwrap() {
            assert_eq!(stock.on_hand, 7);
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đơn vị có kho ưu tiên bị khoá ĐÚNG LÚC đang chờ giữ: chọn lại ở kho khác, không hỏng cả lệnh.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn khoa_don_vi_dung_luc_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let pan = goods(&app, "CHAO").await;
        let mut houses = Vec::new();
        for (code, unit, priority) in [("A", tree.a, 1), ("B", tree.b, 2)] {
            let more =
                json!({"org_id": unit.as_uuid(), "serves": "everyone", "priority": priority});
            let house = warehouse(&app, code, more).await;
            post(&app, receipt(&house, &pan, 5)).await;
            houses.push(house);
        }
        let all = autoxide_testkit::all_tenants(tenant.database());
        let admin = all.begin_write().await.unwrap();
        OrgTree::set_writable(&admin, tenant.id(), tree.a, false).await.unwrap();
        let (inventory, shop, lines) = (orders(&app), tenant.clone(), [of(&pan, 1)]);
        let holding = tokio::spawn(async move {
            let request = HoldRequest::new(HoldKey::new("orders", "late"), tree.root, &lines);
            inventory.hold(&shop, Actor::system(), request).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        admin.commit().await.unwrap();
        let Held::Held(held) = holding.await.unwrap().unwrap() else {
            panic!("phải giữ được ở B")
        };
        assert_eq!(held.lines[0].warehouse_id, uuid(&houses[1]));
        assert_eq!(numbers(&app, &houses[0], &pan).await, (5, 0, 5));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Thứ tự khoá chung: kho trước, cây tổ chức sau. Người sửa kho giữ khoá kho rồi mới khoá cây; lệnh kho nào đang chờ kho đó mà đã giữ cây thì hai bên
/// chờ nhau.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cho_kho_thi_chua_giu_cay() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let pan = goods(&app, "CHAO").await;
        let place = |unit: OrgId| json!({"org_id": unit.as_uuid(), "serves": "everyone"});
        let (from, to) = (warehouse(&app, "A", place(tree.a)).await, warehouse(&app, "B", place(tree.b)).await);
        for house in [&from, &to] {
            post(&app, receipt(house, &pan, 20)).await;
        }
        let sending = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 1}]});
        let mut sent = Vec::new();
        for _ in 0..2 {
            sent.push(id(&ok(&app, "ada", "POST", "/transfers", Some(sending.clone())).await));
        }
        let count = id(&ok(&app, "ada", "POST", "/counts", Some(json!({"warehouse_id": to}))).await);
        let lines = json!({"lines": [{"variant_id": pan, "counted": 20}]});
        let held = json!({"key": "k", "org_id": tree.a.as_uuid(), "lines": [{"variant_id": pan, "quantity": 30}]});
        for (method, uri, body) in [
            ("POST", "/transfers".to_owned(), Some(sending)),
            ("POST", format!("/transfers/{}/cancel", sent[1]), None),
            ("PUT", format!("/counts/{count}/lines"), Some(lines)),
            ("POST", format!("/counts/{count}/post"), Some(json!({}))),
            ("POST", format!("/transfers/{}/receive", sent[0]), Some(json!({}))),
            ("POST", "/holds".to_owned(), Some(held)),
            ("POST", "/movements".to_owned(), Some(receipt(&to, &pan, 1))),
        ] {
            let all = autoxide_testkit::all_tenants(tenant.database());
            let editor = all.begin_write().await.unwrap();
            let find = editor.find::<Warehouse>().filter(Warehouse::ID.eq(uuid(&to)));
            find.for_update().one().await.unwrap().unwrap();
            let (working, address) = (app.clone(), uri.clone());
            let command = tokio::spawn(async move { ok(&working, "ada", method, &address, body).await });
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let lock = OrgTree::set_writable(&editor, tenant.id(), tree.b, true);
            let free = tokio::time::timeout(std::time::Duration::from_millis(500), lock).await;
            free.unwrap_or_else(|_| panic!("{method} {uri} giữ cây trong lúc chờ kho")).unwrap();
            editor.commit().await.unwrap();
            command.await.unwrap();
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đang chờ cây tổ chức thì lệnh giữ hàng chưa giữ dòng tồn nào: phiếu nhập, xuất khoá cây trước, dòng tồn sau.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cho_cay_thi_chua_giu_dong_ton() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let pan = goods(&app, "CHAO").await;
        let house = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        post(&app, receipt(&house, &pan, 5)).await;
        let all = autoxide_testkit::all_tenants(tenant.database());
        let admin = all.begin_write().await.unwrap();
        OrgTree::set_writable(&admin, tenant.id(), tree.a, true).await.unwrap();
        let (inventory, shop, lines) = (orders(&app), tenant.clone(), [of(&pan, 1)]);
        let holding = tokio::spawn(async move {
            let request = HoldRequest::new(HoldKey::new("orders", "1"), tree.a, &lines);
            inventory.hold(&shop, Actor::system(), request).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let lock = admin.find::<Stock>().for_update().all();
        let free = tokio::time::timeout(std::time::Duration::from_millis(500), lock).await;
        free.expect("lệnh giữ đã khoá dòng tồn trước cây").unwrap();
        admin.commit().await.unwrap();
        assert!(matches!(holding.await.unwrap().unwrap(), Held::Held(_)));
        audit(&app).await;
    })
    .await
    .unwrap();
}
