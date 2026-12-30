//! Phản ví dụ của lượt kiểm lại phần sửa: hạn giữ hàng của đơn, và tin của tài khoản vừa xoá.

use super::review3::row;
use super::review4::at_once;
use super::*;

async fn hold_of(store: &Store, order: &Value) -> Option<(HoldStatus, Option<Timestamp>)> {
    let now = row(store, order).await;
    let inventory = store.api::<dyn Inventory>().unwrap();
    let key = format!("{}:{}", now.id, now.hold_attempt);
    let hold =
        inventory.find_hold(&store.default_tenant(), HoldKey::new("orders", &key)).await.unwrap();
    hold.map(|hold| (hold.status, hold.until))
}

async fn backorder(store: &Store, variant: &str) {
    let uri = format!("/inventory/warehouses/{}/stock/{variant}/settings", store.house);
    ok(store, "boss", "PUT", &uri, Some(json!({"allow_backorder": true}))).await;
}

/// Đơn thiếu hàng, cửa hàng mở đặt trước rồi bấm giao sớm (hàng chưa về): đơn nói "đang giữ" thì kho phải giữ cho nó tới khi hàng về.
#[tokio::test]
async fn bam_giao_som_don_dat_truoc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 1).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&order, "confirm").await;
        // Hàng vỡ trong kho, lần giữ hết hạn / mất: đơn thành thiếu.
        let inventory = store.api::<dyn Inventory>().unwrap();
        inventory.release(&store.default_tenant(), Actor::system(), HoldKey::new("orders", &format!("{}:1", id(&order)))).await.unwrap();
        let body = json!({"warehouse_id": store.house, "kind": "issue", "reason": "damage", "lines": [{"variant_id": pan, "quantity": 1}]});
        ok(&store, "boss", "POST", "/inventory/movements", Some(body)).await;
        let ship = format!("/orders/{}/ship", id(&order));
        refused(&store, "boss", "POST", &ship, Some(json!({})), (409, "orders.not_enough_stock")).await;
        assert_eq!(row(&store, &order).await.stock, "short");
        backorder(&store, &pan).await;
        refused(&store, "boss", "POST", &ship, Some(json!({})), (409, "inventory.goods_not_here")).await;
        let now = row(&store, &order).await;
        assert!(["held", "to_keep"].contains(&now.stock.as_str()));
        pass(&store, Duration::from_hours(3)).await;
        // Hàng về đúng một cái; người khác đặt; đơn này đã được hứa trước.
        store.receive(&pan, 1).await;
        let after = store.stock_of(&pan).await;
        // Người mua sau lấy mất cái duy nhất vừa về.
        let (late, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&late, "confirm").await;
        assert_eq!(after, (1, 1, 0), "đơn ghi đang giữ mà kho đã nhả");
    })
    .await
    .unwrap();
}

/// Đơn đặt trước đã nhận, vài ngày bấm giao một lần xem hàng về chưa: lần giữ không được trôi hết hạn.
#[tokio::test]
async fn bam_giao_nhieu_lan_khong_gia_han() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 0).await;
        store.receive(&pan, 1).await;
        backorder(&store, &pan).await;
        let (first, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.steps(&first, &["confirm", "ship"]).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&order, "confirm").await;
        let ship = format!("/orders/{}/ship", id(&order));
        let mut lost = None;
        for day in 1..=60 {
            pass(&store, Duration::from_hours(23)).await;
            if day % 6 == 0 {
                refused(
                    &store,
                    "boss",
                    "POST",
                    &ship,
                    Some(json!({})),
                    (409, "inventory.goods_not_here"),
                )
                .await;
            }
            let (now, hold) = (row(&store, &order).await, hold_of(&store, &order).await);
            if now.stock == "held"
                && hold.as_ref().is_none_or(|(status, _)| *status != HoldStatus::Held)
            {
                lost.get_or_insert((day, now.stock, hold));
            }
        }
        assert!(lost.is_none());
    })
    .await
    .unwrap();
}

/// Hàng về đúng lúc nhiều người bấm giao một đơn thiếu: kho trừ một, đơn không kẹt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hang_ve_dung_luc_bam_giao() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let mut wrong = Vec::new();
        let inventory = store.api::<dyn Inventory>().unwrap();
        for round in 0..40_u64 {
            store.clock().advance(Duration::from_mins(10));
            let pan = store.goods(&format!("C{round}"), 108_000, 1).await;
            let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
            store.step(&order, "confirm").await;
            inventory.release(&store.default_tenant(), Actor::system(), HoldKey::new("orders", &format!("{}:1", id(&order)))).await.unwrap();
            let body = json!({"warehouse_id": store.house, "kind": "issue", "reason": "damage", "lines": [{"variant_id": pan, "quantity": 1}]});
            ok(&store, "boss", "POST", "/inventory/movements", Some(body)).await;
            if round % 2 == 0 { backorder(&store, &pan).await; }
            let uri = format!("/orders/{}/ship", id(&order));
            let receipt = json!({"warehouse_id": store.house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": pan, "quantity": 5}]});
            let mut commands: Vec<_> = (0..4).map(|_| ("boss", "POST", uri.clone(), Some(json!({})))).collect();
            commands.insert(1 + (round % 3) as usize, ("boss", "POST", "/inventory/movements".to_owned(), Some(receipt)));
            let answers = at_once(&store, commands).await;
            let codes: Vec<_> = answers.iter().map(|(s, a)| format!("{s} {}", a["code"].as_str().unwrap_or(""))).collect();
            let now = row(&store, &order).await;
            let hold = hold_of(&store, &order).await;
            // Làm như người thật: giữ lại rồi bấm giao lần nữa.
            if now.stock == "short" { let _ = call(&store, "boss", "POST", &format!("/orders/{}/hold-goods", id(&order)), None).await; }
            if now.status != "shipped" { let _ = call(&store, "boss", "POST", &uri, Some(json!({}))).await; }
            let end = row(&store, &order).await;
            let stock = store.stock_of(&pan).await;
            if end.status != "shipped" || stock != (4, 0, 4) {
                wrong.push(format!("lần {round}: {codes:?}; ngay sau: {} {} {hold:?}; cuối: {} {} kho {stock:?}", now.status, now.stock, end.status, end.stock));
            }
        }
        assert!(wrong.is_empty(), "{} lần sai trên 40", wrong.len());
    })
    .await
    .unwrap();
}

/// Gia hạn đầu ngày cùng lúc với giao, huỷ, chuẩn bị; nhiều đơn hơn một lượt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gia_han_cung_luc_voi_moi_lenh() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 900).await;
        let mut orders = Vec::new();
        for n in 0..130 {
            if n % 20 == 0 {
                store.clock().advance(Duration::from_hours(1));
                drain(&store).await;
            }
            let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
            store.step(&order, "confirm").await;
            orders.push(order);
        }
        for round in 0..3 {
            store.clock().advance(Duration::from_days(8));
            drain(&store).await;
            store.clock().advance(Duration::from_mins(40));
            let (jobs, clock) = (store.clone(), store.clock().clone());
            let job = tokio::spawn(async move {
                clock
                    .run(async {
                        for _ in 0..60 {
                            if jobs.run_jobs().await.unwrap() == 0 {
                                break;
                            }
                        }
                    })
                    .await
            });
            let some = orders.iter().skip(round * 40).take(40);
            let commands = some
                .enumerate()
                .map(|(n, order)| {
                    let what = ["ship", "cancel", "prepare", "ship"][n % 4];
                    let body =
                        if what == "cancel" { json!({"reason": "other"}) } else { json!({}) };
                    ("boss", "POST", format!("/orders/{}/{what}", id(order)), Some(body))
                })
                .collect();
            at_once(&store, commands).await;
            job.await.unwrap();
            pass(&store, Duration::from_hours(1)).await;
            audit(&store).await;
        }
        // Máy chủ tắt 45 ngày: mọi đơn còn mở giữ lại được vì hàng còn đủ.
        store.clock().advance(Duration::from_days(45));
        drain(&store).await;
        for _ in 0..3 {
            pass(&store, Duration::from_mins(20)).await;
        }
        store.clock().advance(Duration::from_days(1));
        for _ in 0..3 {
            pass(&store, Duration::from_mins(20)).await;
        }
        audit(&store).await;
        let mut kinds: BTreeMap<(String, String), usize> = BTreeMap::new();
        for order in &orders {
            let now = row(&store, order).await;
            *kinds.entry((now.status, now.stock)).or_default() += 1;
        }
        assert!(
            kinds
                .keys()
                .all(|(_, stock)| ["held", "committed", "released"].contains(&stock.as_str()))
        );
    })
    .await
    .unwrap();
}

/// Xoá tài khoản ngay sau một bước của đơn, trước khi tin của bước đó được gửi.
#[tokio::test]
async fn xoa_tai_khoan_ngay_sau_mot_buoc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = store.buys("lan", &[(&pan, 1)], json!({"email": "lan@example.com"})).await;
        drain(&store).await;
        let mailer = store.api::<FakeMailer>().unwrap();
        mailer.clear();
        store.step(&order, "confirm").await;
        store
            .api::<Unknown>()
            .unwrap()
            .0
            .lock()
            .unwrap()
            .push((store.default_tenant().id(), Uuid::from_u128(LAN)));
        super::other_buyers::user_deleted(&store, LAN).await;
        drain(&store).await;
        // Không còn tài khoản để báo: tin đi bằng thư, tới địa chỉ người đó ghi trên đơn.
        let sent = mailer.sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].to, "lan@example.com");
    })
    .await
    .unwrap();
}
