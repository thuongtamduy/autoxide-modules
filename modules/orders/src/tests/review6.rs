//! Phản ví dụ của lượt xem lại lần hai: hàng về đúng lúc bấm giao, mọi thứ tự của một khoản hoàn, số điện thoại của người khác.

use std::sync::atomic::Ordering;

use autoxide_kernel::privacy::Subject;

use super::plugs::{Fakes, plugged};
use super::review3::{online, paid_by_gateway, pay, refund_told, row};
use super::review4::at_once;
use super::review5_split::{all_holds, moves, shared_goods};
use super::splitting::{World, boss, entered, stock_in, world};
use super::*;
use crate::api::RefundOutcome;

const HALF: i64 = 50_000;

/// Đơn đã huỷ, trả đủ qua cổng, một khoản hoàn 50.000 qua cổng đang chờ.
async fn waiting(store: &Store, fakes: &Fakes, pan: &str, tag: &str) -> (Value, Uuid, String) {
    let order = online(store, pan).await;
    let (payment, _) = paid_by_gateway(store, fakes, &order, tag).await;
    store.step(&order, "cancel").await;
    let refund = asks(store, fakes, &order, payment, "g1").await;
    (order, payment, refund)
}

async fn asks(store: &Store, fakes: &Fakes, order: &Value, payment: Uuid, key: &str) -> String {
    fakes.gateway.broken.store(true, Ordering::SeqCst);
    let body = json!({"key": key, "amount_minor": HALF, "payment_id": payment});
    let refund =
        ok(store, "boss", "POST", &format!("/orders/{}/refunds", id(order)), Some(body)).await;
    assert_eq!(refund["status"], "pending");
    id(&refund)
}

fn sent(number: &str) -> RefundOutcome {
    RefundOutcome::Refunded { reference: number.into() }
}

/// Nhân viên ghi "đã hoàn", rồi CỔNG xác nhận đã hoàn. Từ đó là tin của cổng: không ai gỡ được bằng một lần bấm nhầm hay một tin cũ tới muộn.
async fn confirmed_then(late_refusal: bool) {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _, refund) = waiting(&store, &fakes, &pan, "T").await;
        let uri = format!("/orders/{}/refunds", id(&order));
        let settle = format!("{uri}/{refund}/settle");
        ok(&store, "boss", "POST", &settle, Some(json!({"refunded": true, "reference": "R1"})))
            .await;
        refund_told(&store, &refund, sent("R1")).await.unwrap();
        if late_refusal {
            refund_told(&store, &refund, RefundOutcome::Refused).await.unwrap();
        } else {
            let undo = Some(json!({"refunded": false}));
            refused(&store, "boss", "POST", &settle, undo, (409, "orders.payment_conflict")).await;
        }
        let now = row(&store, &order).await;
        assert_eq!(now.refunded_minor, HALF, "khoản cổng đã xác nhận bị gỡ: hoàn được lần nữa");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cong_xac_nhan_roi_nguoi_go() {
    confirmed_then(false).await;
}

#[tokio::test]
async fn cong_xac_nhan_roi_tin_tu_choi_cu() {
    confirmed_then(true).await;
}

/// Cổng dùng MỘT số cho hai khoản hoàn: một dòng ghi tay chỉ thay được một khoản.
#[tokio::test]
async fn mot_dong_tay_thay_mot_khoan() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 158_000, 9).await;
        let (order, payment, first) = waiting(&store, &fakes, &pan, "T").await;
        let second = asks(&store, &fakes, &order, payment, "g2").await;
        ok(
            &store,
            "boss",
            "POST",
            &format!("/orders/{}/refunds", id(&order)),
            Some(pay("h", "bank_transfer", HALF, Some("R1"))),
        )
        .await;
        for one in [&first, &second] {
            refund_told(&store, one, sent("R1")).await.unwrap();
        }
        let now = row(&store, &order).await;
        assert_eq!(now.refunded_minor, 2 * HALF, "một khoản đã đi mà không được tính");
    })
    .await
    .unwrap();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Do {
    StaffYes,
    StaffNo,
    Hand,
    HandOther,
    Told,
    Refused,
}

/// Mọi thứ tự của bốn việc: khoản cổng đã báo hoàn (và được nhận) thì số R1 được tính đúng một lần từ đó về sau, và sổ luôn khớp.
#[tokio::test]
async fn moi_thu_tu() {
    TestDatabase::run(async |test| {
        use Do::{Hand, HandOther, Refused, StaffNo, StaffYes, Told};
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 2_000).await;
        let all = [StaffYes, StaffNo, Hand, HandOther, Told, Refused];
        let mut wrong: BTreeMap<String, String> = BTreeMap::new();
        let mut count = 0;
        for a in all {
            for b in all {
                for c in all {
                    for d in [Told, StaffNo, Refused] {
                        let plan = [a, b, c, d];
                        if !plan.contains(&Told) || a == b || b == c || c == d {
                            continue;
                        }
                        count += 1;
                        if count % 20 == 0 {
                            store.clock().advance(Duration::from_hours(2));
                        }
                        let (order, _, refund) =
                            waiting(&store, &fakes, &pan, &format!("T{count}")).await;
                        let uri = format!("/orders/{}/refunds", id(&order));
                        let settle = format!("{uri}/{refund}/settle");
                        let mut log = Vec::new();
                        let mut paid_out = false;
                        for (n, one) in plan.into_iter().enumerate() {
                            let good = match one {
                                StaffYes => call(
                                    &store,
                                    "boss",
                                    "POST",
                                    &settle,
                                    Some(json!({"refunded": true, "reference": "R 1"})),
                                )
                                .await
                                .0
                                .is_success(),
                                StaffNo => call(
                                    &store,
                                    "boss",
                                    "POST",
                                    &settle,
                                    Some(json!({"refunded": false})),
                                )
                                .await
                                .0
                                .is_success(),
                                Hand => call(
                                    &store,
                                    "boss",
                                    "POST",
                                    &uri,
                                    Some(pay(&format!("h{n}"), "bank_transfer", HALF, Some("r1"))),
                                )
                                .await
                                .0
                                .is_success(),
                                HandOther => call(
                                    &store,
                                    "boss",
                                    "POST",
                                    &uri,
                                    Some(pay(&format!("o{n}"), "cod", 7, None)),
                                )
                                .await
                                .0
                                .is_success(),
                                Told => {
                                    let good =
                                        refund_told(&store, &refund, sent("R1")).await.is_ok();
                                    paid_out |= good;
                                    good
                                }
                                Refused => refund_told(&store, &refund, RefundOutcome::Refused)
                                    .await
                                    .is_ok(),
                            };
                            let read = store.default_tenant();
                            let find = read.db().read_latest();
                            let rows = find
                                .find::<Payment>()
                                .filter(Payment::ORDER_ID.eq(uuid(&id(&order))))
                                .all()
                                .await
                                .unwrap();
                            let counted = rows
                                .iter()
                                .filter(|row| {
                                    row.kind == "refund"
                                        && row.status == "succeeded"
                                        && row
                                            .reference
                                            .as_deref()
                                            .map(|r| r.replace(' ', "").to_uppercase())
                                            .as_deref()
                                            == Some("R1")
                                })
                                .count();
                            log.push(format!("{one:?}={good}({counted})"));
                            if counted > 1 || (paid_out && counted != 1) {
                                wrong.insert(format!("{plan:?}"), log.join(" "));
                            }
                        }
                    }
                }
            }
        }
        audit(&store).await;
        assert!(wrong.is_empty());
    })
    .await
    .unwrap();
}

/// Ghi tay R1 và cổng báo R1 đúng cùng lúc, xen với chốt tay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_so_cung_luc() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let store = Arc::new(store);
        let pan = store.goods("CHAO", 108_000, 90).await;
        for round in 0..40_u64 {
            store.clock().advance(Duration::from_mins(5));
            let (order, _, refund) = waiting(&store, &fakes, &pan, &format!("T{round}")).await;
            let uri = format!("/orders/{}/refunds", id(&order));
            let mut commands = vec![(
                "boss",
                "POST",
                uri.clone(),
                Some(pay("h", "bank_transfer", HALF, Some("r1"))),
            )];
            if round % 2 == 0 {
                commands.push((
                    "boss",
                    "POST",
                    format!("{uri}/{refund}/settle"),
                    Some(json!({"refunded": true, "reference": "R 1"})),
                ));
            }
            let (other, clock, one) = (store.clone(), store.clock().clone(), refund.clone());
            let told = tokio::spawn(async move {
                clock
                    .run(refund_told(&other, &one, sent("R1")))
                    .await
                    .map_err(|e| e.code().to_owned())
            });
            let answers = at_once(&store, commands).await;
            told.await.unwrap().unwrap();
            assert!(answers.iter().all(|(status, _)| *status == 200), "{answers:?}");
            let now = row(&store, &order).await;
            assert_eq!((now.refunded_minor, now.refunding_minor), (HALF, 0), "lần {round}");
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Người ghi nhầm "đã hoàn", cổng báo từ chối: hạn 30 ngày phải hoàn tính từ đâu.
#[tokio::test]
async fn han_hoan_sau_khi_go() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 20_000, 9).await;
        let order = online(&store, &pan).await;
        let (payment, amount) = paid_by_gateway(&store, &fakes, &order, "T").await;
        store.step(&order, "cancel").await;
        let first = row(&store, &order).await.refund_since;
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let uri = format!("/orders/{}/refunds", id(&order));
        let refund = id(&ok(
            &store,
            "boss",
            "POST",
            &uri,
            Some(json!({"key": "1", "amount_minor": amount, "payment_id": payment})),
        )
        .await);
        ok(
            &store,
            "boss",
            "POST",
            &format!("{uri}/{refund}/settle"),
            Some(json!({"refunded": true, "reference": "NHAM"})),
        )
        .await;
        store.clock().advance(Duration::from_days(20));
        refund_told(&store, &refund, RefundOutcome::Refused).await.unwrap();
        let now = row(&store, &order).await;
        assert_eq!(now.refund_since, first);
    })
    .await
    .unwrap();
}

/// Đơn đặt trước đang giữ, hàng về đúng lúc nhiều người bấm giao; rồi job chạy, bấm giao lại: kho chỉ trừ MỘT lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hang_ve_luc_bam_giao_roi_job() {
    goods_come_while_shipping(5).await;
}

/// Bấm đúp.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hang_ve_luc_bam_dup_giao_roi_job() {
    goods_come_while_shipping(2).await;
}

async fn goods_come_while_shipping(width: usize) {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let mut wrong = Vec::new();
        for round in 0..120_u64 {
            store.clock().advance(Duration::from_mins(10));
            // Không để việc nền dồn lại qua các vòng.
            drain(&store).await;
            let pan = store.goods(&format!("C{round}"), 108_000, 1).await;
            let uri = format!("/inventory/warehouses/{}/stock/{pan}/settings", store.house);
            ok(&store, "boss", "PUT", &uri, Some(json!({"allow_backorder": true}))).await;
            moves(&store, "boss", &store.house, "issue", &pan, 1).await;
            let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
            store.step(&order, "confirm").await;
            let ship = format!("/orders/{}/ship", id(&order));
            let receipt = json!({"warehouse_id": store.house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": pan, "quantity": 5}]});
            let mut commands: Vec<_> = (0..width).map(|_| ("boss", "POST", ship.clone(), Some(json!({})))).collect();
            commands.insert(usize::try_from(round).unwrap() % width, ("boss", "POST", "/inventory/movements".to_owned(), Some(receipt)));
            let answers = at_once(&store, commands).await;
            let now = row(&store, &order).await;
            let holds = all_holds(&store, &store.default_tenant(), &order).await;
            if now.status == "shipped" { continue; }
            pass(&store, Duration::from_mins(20)).await;
            let healed = row(&store, &order).await;
            let _ = call(&store, "boss", "POST", &ship, Some(json!({}))).await;
            let end = row(&store, &order).await;
            let stock = store.stock_of(&pan).await;
            if end.status != "shipped" || stock != (4, 0, 4) {
                let codes: Vec<_> = answers.iter().map(|(s, a)| format!("{s} {}", a["code"].as_str().unwrap_or(""))).collect();
                wrong.push(format!("lần {round}: {codes:?} ngay sau {} {holds:?}; sau job {} ; cuối {} {} kho {stock:?} {:?}", now.stock, healed.stock, end.status, end.stock, all_holds(&store, &store.default_tenant(), &order).await));
            }
        }
        assert!(wrong.is_empty(), "{} lần sai", wrong.len());
    })
    .await
    .unwrap();
}

/// Mặt hàng đổi loại (không còn theo kho) khi đơn đang thiếu: đơn không được kẹt.
#[tokio::test]
async fn hang_doi_loai_khi_don_thieu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 1).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&order, "confirm").await;
        let inventory = store.api::<dyn Inventory>().unwrap();
        inventory
            .release(
                &store.default_tenant(),
                Actor::system(),
                HoldKey::new("orders", &format!("{}:1", id(&order))),
            )
            .await
            .unwrap();
        moves(&store, "boss", &store.house, "issue", &pan, 1).await;
        let ship = format!("/orders/{}/ship", id(&order));
        refused(&store, "boss", "POST", &ship, Some(json!({})), (409, "orders.not_enough_stock"))
            .await;
        let (_, list) = call(&store, "boss", "GET", "/catalog/products", None).await;
        let product = id(&list["data"][0]);
        let service = Some(json!({"kind": "service"}));
        ok(&store, "boss", "PATCH", &format!("/catalog/products/{product}"), service).await;
        ok(&store, "boss", "POST", &format!("/orders/{}/hold-goods", id(&order)), None).await;
        pass(&store, Duration::from_mins(20)).await;
        let now = row(&store, &order).await;
        assert_eq!((now.stock.as_str(), now.hold_attempt < 5), ("held", true));
        ok(&store, "boss", "POST", &ship, Some(json!({}))).await;
    })
    .await
    .unwrap();
}

async fn at_once_in(
    world: &Arc<World>,
    commands: Vec<(&'static str, String, Value)>,
) -> Vec<String> {
    let tasks: Vec<_> = commands
        .into_iter()
        .map(|(who, uri, body)| {
            let (world, clock) = (world.clone(), world.clock().clone());
            tokio::spawn(
                async move { clock.run(call(&world, who, "POST", &uri, Some(body))).await },
            )
        })
        .collect();
    let mut answers = Vec::new();
    for task in tasks {
        let (status, answer) = task.await.unwrap();
        assert!(status.as_u16() < 500, "{status} {answer}");
        answers.push(format!("{} {}", status.as_u16(), answer["code"].as_str().unwrap_or("")));
    }
    answers
}

/// Tách khi đơn giữ ở hai kho; ngay sau đó ba người bấm giao cùng lúc với job hỏi lại kho. Rồi gộp về, bấm giữ lại / giao / huỷ cùng lúc với job. Không trừ hai lần, không giữ thừa.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_kho_moi_lenh_cung_luc() {
    TestDatabase::run(async |test| {
        let world = Arc::new(world(test, false).await);
        let a = world.tree.a.as_uuid();
        let (pan, central) = shared_goods(&world, 0, 0).await;
        let mut orders = Vec::new();
        for n in 0..8 {
            // Mỗi đơn 5 cái: 3 ở nhánh, 2 ở kho tổng.
            moves(&world, "boss", &world.house, "receipt", &pan, 3).await;
            moves(&world, "boss", &central, "receipt", &pan, 2).await;
            let body = entered(
                &format!("{n}"),
                a,
                &pan,
                json!({"lines": [{"variant_id": pan, "quantity": 5}]}),
            );
            let order = ok(&world, "boss", "POST", "/orders", Some(body)).await;
            ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(&order)), None).await;
            orders.push(order);
        }
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        world.clock().advance(Duration::from_mins(3));
        let jobs = |world: &Arc<World>| {
            let (world, clock) = (world.clone(), world.clock().clone());
            tokio::spawn(async move { clock.run(drain(&world)).await })
        };
        world.clock().advance(Duration::from_mins(16));
        let job = jobs(&world);
        let mut commands = Vec::new();
        for order in &orders[..4] {
            for _ in 0..3 {
                commands.push(("north", format!("/orders/{}/ship", id(order)), json!({})));
            }
        }
        at_once_in(&world, commands).await;
        job.await.unwrap();
        for _ in 0..3 {
            pass(&world, Duration::from_mins(20)).await;
        }
        assert_eq!(stock_in(&world, "north", &world.house, &pan).await, (24, 0, 24));
        for order in &orders {
            assert_eq!(super::splitting::row(&north, order).await.unwrap().stock, "short");
        }
        world.merge_tenant("acme-a", "acme", world.tree.root).await.unwrap();
        world.clock().advance(Duration::from_mins(16));
        let job = jobs(&world);
        let mut commands = Vec::new();
        for (n, order) in orders.iter().enumerate() {
            for what in [
                ["hold-goods", "ship"],
                ["ship", "ship"],
                ["cancel", "hold-goods"],
                ["ship", "cancel"],
            ][n % 4]
            {
                commands.push((
                    "boss",
                    format!("/orders/{}/{what}", id(order)),
                    if what == "cancel" { json!({"reason": "other"}) } else { json!({}) },
                ));
            }
        }
        at_once_in(&world, commands).await;
        job.await.unwrap();
        for _ in 0..4 {
            pass(&world, Duration::from_mins(20)).await;
        }
        let mut wanted = (0, 0);
        for order in &orders {
            let now = super::splitting::row(&world.acme, order).await.unwrap();
            if now.status == "shipped" {
                wanted.0 += 5;
            }
            if now.stock == "held" {
                wanted.1 += 5;
            }
        }
        let (x, y) = (
            stock_in(&world, "boss", &world.house, &pan).await,
            stock_in(&world, "boss", &central, &pan).await,
        );
        assert_eq!(x.0 + y.0, 40 - wanted.0, "hàng trong kho");
    })
    .await
    .unwrap();
}

/// Đơn của tài khoản KHÔNG có email, số điện thoại là của người khác. Sau khi tách, người có số đó hỏi dữ liệu của mình: không được nhận cả đơn, vì không ai được gửi mã.
async fn asked_by_phone(email: Option<&str>) {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let a = world.tree.a.as_uuid();
        ok(&world, "boss", "PUT", "/kernel/settings/content.sites", Some(json!({"value": json!({"a": {"org_id": a}}).to_string()}))).await;
        ok(&world, "lan", "POST", "/orders/cart/lines?site=a", Some(json!({"variant_id": world.service, "quantity": 1}))).await;
        let body = json!({"checkout_key": "1", "expected_total_minor": 100_000, "name": "Lan BIMAT", "phone": "0987654321", "email": email, "note": "BIMAT", "payment_method": "cod"});
        let order = ok(&world, "lan", "POST", "/orders/checkout?site=a", Some(body)).await["order"].clone();
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        world.api::<Unknown>().unwrap().0.lock().unwrap().push((north.id(), Uuid::from_u128(LAN)));
        drain(&world).await;
        world.api::<FakeMailer>().unwrap().clear();
        let modules = world.modules();
        let subject = Subject::Phone("+84987654321".into());
        let before = modules.personal_data().subjects().export(&north, &subject).await.unwrap()["orders"].to_string();
        ok(&world, "north", "POST", &format!("/orders/{}/confirm", id(&order)), None).await;
        drain(&world).await;
        let after = modules.personal_data().subjects().export(&north, &subject).await.unwrap()["orders"].to_string();
        assert!(!before.contains("BIMAT"));
        // Gộp về: tài khoản lại xem được đơn; người có số kia xoá dữ liệu "của mình" thì đơn không được rời tài khoản của Lan.
        ok(&world, "north", "POST", &format!("/orders/{}/cancel", id(&order)), Some(json!({"reason": "other"}))).await;
        drain(&world).await;
        world.merge_tenant("acme-a", "acme", world.tree.root).await.unwrap();
        world.api::<Unknown>().unwrap().0.lock().unwrap().clear();
        modules.personal_data().subjects().erase(&world.acme, &subject).await.unwrap();
        let mine = call(&world, "lan", "GET", &format!("/orders/me/{}", id(&order)), None).await.0;
        assert!(!after.contains("BIMAT"), "người chỉ nêu số điện thoại nhận cả đơn của tài khoản khác");
        assert!(mine.is_success());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_neu_so_dien_thoai_khong_email() {
    asked_by_phone(None).await;
}

#[tokio::test]
async fn nguoi_neu_so_dien_thoai_co_email() {
    asked_by_phone(Some("lan@example.com")).await;
}

/// Gộp về rồi huỷ ngay đơn đang thiếu: lần giữ cũ ở kho tổng có về không.
#[tokio::test]
async fn gop_ve_roi_huy_ngay() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let a = world.tree.a.as_uuid();
        let (pan, central) = shared_goods(&world, 0, 5).await;
        let mut orders = Vec::new();
        for n in 0..3 {
            let order = ok(
                &world,
                "boss",
                "POST",
                "/orders",
                Some(entered(&format!("{n}"), a, &pan, json!({}))),
            )
            .await;
            ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(&order)), None).await;
            orders.push(order);
        }
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        for _ in 0..3 {
            pass(&world, Duration::from_mins(20)).await;
        }
        world.merge_tenant("acme-a", "acme", world.tree.root).await.unwrap();
        ok(
            &world,
            "boss",
            "POST",
            &format!("/orders/{}/cancel", id(&orders[0])),
            Some(json!({"reason": "other"})),
        )
        .await;
        for _ in 0..10 {
            if world.deliver_events().await.unwrap() == 0 {
                break;
            }
        }
        ok(
            &world,
            "boss",
            "POST",
            &format!("/orders/{}/cancel", id(&orders[1])),
            Some(json!({"reason": "other"})),
        )
        .await;
        for _ in 0..3 {
            pass(&world, Duration::from_mins(20)).await;
        }
        let now = stock_in(&world, "boss", &central, &pan).await;
        assert_eq!(now, (5, 1, 4));
    })
    .await
    .unwrap();
}

/// Như `hang_ve_luc_bam_giao_roi_job`, nhưng người bán thấy đơn chưa giao nên huỷ: hàng phải còn đủ trong kho.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hang_ve_luc_bam_giao_roi_huy() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let mut wrong = Vec::new();
        for round in 0..60_usize {
            store.clock().advance(Duration::from_mins(10));
            let pan = store.goods(&format!("C{round}"), 108_000, 1).await;
            let uri = format!("/inventory/warehouses/{}/stock/{pan}/settings", store.house);
            ok(&store, "boss", "PUT", &uri, Some(json!({"allow_backorder": true}))).await;
            moves(&store, "boss", &store.house, "issue", &pan, 1).await;
            let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
            store.step(&order, "confirm").await;
            let ship = format!("/orders/{}/ship", id(&order));
            let receipt = json!({"warehouse_id": store.house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": pan, "quantity": 5}]});
            let mut commands: Vec<_> = (0..2).map(|_| ("boss", "POST", ship.clone(), Some(json!({})))).collect();
            commands.insert(round % 2, ("boss", "POST", "/inventory/movements".to_owned(), Some(receipt)));
            at_once(&store, commands).await;
            // Không để việc nền dồn lại qua các vòng.
            drain(&store).await;
            if row(&store, &order).await.status == "shipped" { continue; }
            let before = format!("{} {:?}", row(&store, &order).await.stock, all_holds(&store, &store.default_tenant(), &order).await);
            store.step(&order, "cancel").await;
            pass(&store, Duration::from_mins(20)).await;
            let end = row(&store, &order).await;
            if store.stock_of(&pan).await != (5, 0, 5) { wrong.push(format!("lần {round}: {before} -> {} {} kho {:?}", end.status, end.stock, store.stock_of(&pan).await)); }
        }
        assert!(wrong.is_empty(), "{} lần sai", wrong.len());
    })
    .await
    .unwrap();
}
