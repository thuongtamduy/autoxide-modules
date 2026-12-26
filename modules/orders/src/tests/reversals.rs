//! Đảo khoản tiền ghi tay nhầm: dòng cũ giữ nguyên, sổ đúng lại, ghi lại đúng được, và đơn chờ tiền như trước.

use autoxide_testkit::tool;

use super::plugs::plugged;
use super::review3::{online, paid_by_gateway, pay, refund_told, reports, row};
use super::*;
use crate::api::RefundOutcome;

fn reverse_uri(order: &Value, payment: &Value) -> String {
    format!("/orders/{}/payments/{}/reverse", id(order), id(payment))
}

fn why() -> Option<Value> {
    Some(json!({"note": "Gõ nhầm một số 0"}))
}

async fn bank(store: &Store, pan: &str) -> Value {
    store.guest_buys(&[(pan, 1)], json!({"payment_method": "bank_transfer"})).await.0
}

/// Gõ 138.000 cho lần chuyển 13.800: đảo, rồi ghi lại đúng số tiền với đúng số giao dịch đó.
#[tokio::test]
async fn go_nham_so_tien_thi_dao_roi_ghi_lai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = bank(&store, &pan).await;
        let uri = format!("/orders/{}/payments", id(&order));
        let typed = pay("1", "bank_transfer", 138_000, Some("FT5"));
        let wrong = ok(&store, "boss", "POST", &uri, Some(typed.clone())).await;
        assert_eq!(row(&store, &order).await.expires_at, None);
        let undo = reverse_uri(&order, &wrong);
        let made = ok(&store, "boss", "POST", &undo, why()).await;
        assert_eq!(
            (&made["kind"], &made["payment_id"], &made["amount_minor"]),
            (&json!("reversal"), &wrong["id"], &json!(138_000))
        );
        // Lần hai: không thêm gì.
        assert_eq!(ok(&store, "boss", "POST", &undo, why()).await["id"], made["id"]);
        let now = row(&store, &order).await;
        assert_eq!((now.paid_minor, now.payment_status.as_str()), (0, "unpaid"));
        // Lại chờ tiền như trước, và kho giữ theo hạn đó.
        assert_eq!(now.expires_at, Some(store.clock().now() + Duration::from_hours(24)));
        audit(&store).await;
        // Lệnh ghi nhầm gửi lại (mạng chậm) không được trả lời "đã ghi".
        refused(&store, "boss", "POST", &uri, Some(typed), (409, "orders.payment_conflict")).await;
        let right = pay("2", "bank_transfer", 13_800, Some("ft5"));
        for _ in 0..2 {
            ok(&store, "boss", "POST", &uri, Some(right.clone())).await;
        }
        assert_eq!(row(&store, &order).await.paid_minor, 13_800);
        // Dòng cũ còn nguyên; sổ lịch sử có người, lý do.
        let seen = store.seen(&order).await;
        let old = seen["payments"].as_array().unwrap().iter().find(|one| one["id"] == wrong["id"]);
        assert_eq!(old, Some(&wrong));
        assert_eq!(seen["payments"].as_array().unwrap().len(), 3);
        let uri = format!("/orders/{}/history?limit=200", id(&order));
        let (_, page) = call(&store, "boss", "GET", &uri, None).await;
        let steps = page["data"].as_array().unwrap();
        let step = steps.iter().find(|step| step["action"] == "payment_reversed").unwrap();
        assert_eq!(step["note"], "Gõ nhầm một số 0");
        assert_eq!(text(&step["created_by"]), Uuid::from_u128(BOSS).to_string());
        // Đơn không ai trả nốt thì tự huỷ, hàng về, và tiền đã nhận thành tiền phải hoàn.
        pass(&store, Duration::from_hours(25)).await;
        let now = row(&store, &order).await;
        assert_eq!((now.status.as_str(), now.stock.as_str()), ("cancelled", "released"));
        assert_eq!(minor(&store.seen(&order).await["amounts"], "refund_due_minor"), 13_800);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Người mua chỉ thấy tiền thật.
#[tokio::test]
async fn nguoi_mua_khong_thay_dong_ghi_nham() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order =
            store.buys("lan", &[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        let uri = format!("/orders/{}/payments", id(&order));
        let wrong = pay("1", "bank_transfer", 100_000, Some("A"));
        let wrong = ok(&store, "boss", "POST", &uri, Some(wrong)).await;
        ok(&store, "boss", "POST", &reverse_uri(&order, &wrong), why()).await;
        ok(&store, "boss", "POST", &uri, Some(pay("2", "bank_transfer", 10_000, Some("A")))).await;
        let mine = ok(&store, "lan", "GET", &format!("/orders/me/{}", id(&order)), None).await;
        let shown = mine["payments"].as_array().unwrap();
        assert_eq!((shown.len(), &shown[0]["amount_minor"]), (1, &json!(10_000)));
        assert!(!mine.to_string().contains("nhầm"));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hoàn tay ghi nhầm: đảo thì lại phải hoàn, hạn chạy từ mốc cũ. Tiền đã hoàn thì phải đảo khoản hoàn trước.
#[tokio::test]
async fn dao_khoan_hoan_ghi_nham() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = bank(&store, &pan).await;
        let paid = store.pays(&order, 138_000).await;
        store.step(&order, "cancel").await;
        let since = row(&store, &order).await.refund_since;
        store.clock().advance(Duration::from_days(5));
        let refunds = format!("/orders/{}/refunds", id(&order));
        let mut body = pay("r", "bank_transfer", 138_000, Some("H1"));
        body["payment_id"] = paid["id"].clone();
        let back = ok(&store, "boss", "POST", &refunds, Some(body.clone())).await;
        assert_eq!(row(&store, &order).await.refund_since, None);
        let undo = reverse_uri(&order, &paid);
        let given_back = (409, "orders.payment_given_back");
        refused(&store, "boss", "POST", &undo, why(), given_back).await;
        ok(&store, "boss", "POST", &reverse_uri(&order, &back), why()).await;
        let now = row(&store, &order).await;
        assert_eq!((now.refunded_minor, now.refund_since), (0, since));
        let used = (409, "orders.payment_conflict");
        refused(&store, "boss", "POST", &refunds, Some(body), used).await;
        // Ghi lại đúng: cùng số giao dịch, một phần.
        let part = pay("s", "bank_transfer", 38_000, Some("H1"));
        ok(&store, "boss", "POST", &refunds, Some(part)).await;
        assert_eq!(row(&store, &order).await.refunded_minor, 38_000);
        // Khoản thu vẫn chưa đảo được: đã hoàn lại một phần của nó.
        refused(&store, "boss", "POST", &undo, why(), given_back).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Dòng của cổng, dòng cổng đã xác nhận, bút toán đảo, dòng của đơn khác, thiếu lý do.
#[tokio::test]
async fn khong_dao_duoc() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let fixed = (409, "orders.payment_not_reversible");
        let order = online(&store, &pan).await;
        let (payment, amount) = paid_by_gateway(&store, &fakes, &order, "T1").await;
        let of_gateway = json!({"id": payment});
        refused(&store, "boss", "POST", &reverse_uri(&order, &of_gateway), why(), fixed).await;

        // Ghi tay trước, cổng báo đúng lần chuyển đó sau: từ nay là lời của cổng.
        let other = online(&store, &pan).await;
        ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&other)), Some(json!({}))).await;
        let (waiting, _) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        let uri = format!("/orders/{}/payments", id(&other));
        let hand = pay("1", "bank_transfer", amount, Some("T2"));
        let hand = ok(&store, "boss", "POST", &uri, Some(hand)).await;
        reports(&store, waiting, "T2", amount).await.unwrap();
        refused(&store, "boss", "POST", &reverse_uri(&other, &hand), why(), fixed).await;

        // Khoản hoàn cũng vậy.
        store.step(&order, "cancel").await;
        fakes.gateway.broken.store(true, std::sync::atomic::Ordering::SeqCst);
        let refunds = format!("/orders/{}/refunds", id(&order));
        let ask = json!({"key": "1", "amount_minor": 50_000, "payment_id": payment});
        let asked = ok(&store, "boss", "POST", &refunds, Some(ask)).await;
        refused(&store, "boss", "POST", &reverse_uri(&order, &asked), why(), fixed).await;
        let typed = pay("2", "bank_transfer", 50_000, Some("R1"));
        let typed = ok(&store, "boss", "POST", &refunds, Some(typed)).await;
        let told = RefundOutcome::Refunded { reference: "R1".into() };
        refund_told(&store, &id(&asked), told).await.unwrap();
        refused(&store, "boss", "POST", &reverse_uri(&order, &typed), why(), fixed).await;

        let plain = online(&store, &pan).await;
        let paid = store.pays(&plain, 1_000).await;
        let undo = reverse_uri(&plain, &paid);
        for empty in ["", "  "] {
            let body = Some(json!({"note": empty}));
            let (status, answer) = call(&store, "boss", "POST", &undo, body).await;
            assert_eq!((status.as_u16(), problems(&answer)), (422, vec!["note:required".into()]));
        }
        let missing = (404, "orders.payment_not_found");
        refused(&store, "boss", "POST", &reverse_uri(&order, &paid), why(), missing).await;
        refused(&store, "clerk", "POST", &undo, why(), (403, "permission_denied")).await;
        let made = ok(&store, "boss", "POST", &undo, why()).await;
        refused(&store, "boss", "POST", &reverse_uri(&plain, &made), why(), fixed).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đơn chưa đủ tiền nữa thì không giao được; hàng đã đi thì sổ nói còn nợ; MCP làm như REST.
#[tokio::test]
async fn don_sau_khi_dao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = bank(&store, &pan).await;
        let paid = store.pays(&order, 138_000).await;
        store.step(&order, "confirm").await;
        let client = store.mcp("boss").await.unwrap();
        let args = json!({"id": id(&order), "payment_id": id(&paid), "note": "x"});
        let answer = client.call_tool(tool("orders.reverse_payment", args)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        client.cancel().await.unwrap();
        let ship = format!("/orders/{}/ship", id(&order));
        refused(&store, "boss", "POST", &ship, Some(json!({})), (409, "orders.not_paid")).await;
        let now = row(&store, &order).await;
        assert!(now.expires_at.is_some() && now.stock == "held");
        audit(&store).await;
        let paid = store.pays(&order, 138_000).await;
        assert_eq!(row(&store, &order).await.expires_at, None);
        store.steps(&order, &["ship", "deliver", "complete"]).await;
        ok(&store, "boss", "POST", &reverse_uri(&order, &paid), why()).await;
        let seen = store.seen(&order).await;
        assert_eq!(
            (&seen["status"], minor(&seen["amounts"], "due_minor"), &seen["expires_at"]),
            (&json!("completed"), 138_000, &Value::Null)
        );
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đảo hai lần, đảo và ghi lại, đảo và hoàn, tất cả cùng lúc: sổ luôn khớp, không âm.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dao_cung_luc_voi_moi_lenh() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 90).await;
        for round in 0..24 {
            store.clock().advance(Duration::from_mins(5));
            let order = bank(&store, &pan).await;
            let paid = store.pays(&order, 100_000).await;
            let of = |what: &str| format!("/orders/{}/{what}", id(&order));
            let mut commands = vec![
                ("boss", "POST", reverse_uri(&order, &paid), why()),
                ("boss", "POST", reverse_uri(&order, &paid), why()),
                ("boss", "POST", of("payments"), Some(pay("n", "cod", 38_000, None))),
            ];
            if round % 2 == 0 {
                store.step(&order, "cancel").await;
                let back = pay("r", "cod", 100_000, None);
                commands.push(("boss", "POST", of("refunds"), Some(back)));
            } else {
                commands.push(("boss", "POST", of("cancel"), Some(json!({"reason": "other"}))));
            }
            super::review4::at_once(&store, commands).await;
            let now = row(&store, &order).await;
            assert!([38_000, 138_000].contains(&now.paid_minor), "{now:?}");
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Trả dư, hoàn phần dư, rồi mới đảo một khoản thu ghi nhầm: đơn còn nợ thì phải ghi được tiền trả nốt.
#[tokio::test]
async fn dao_sau_khi_da_hoan_phan_du() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let of = |what: &str| format!("/orders/{}/{what}", id(&order));
        let wrong = pay("1", "bank_transfer", 60_000, Some("A"));
        let wrong = ok(&store, "boss", "POST", &of("payments"), Some(wrong)).await;
        ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({}))).await;
        let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        let total = due + 60_000;
        reports(&store, payment, "T1", due).await.unwrap();
        reports(&store, payment, "T2", total).await.unwrap();
        ok(&store, "boss", "POST", &of("refunds"), Some(pay("r", "cod", total, None))).await;
        ok(&store, "boss", "POST", &reverse_uri(&order, &wrong), why()).await;
        assert_eq!(minor(&store.seen(&order).await["amounts"], "due_minor"), 60_000);
        let over = Some(pay("2", "cod", total + 1, None));
        refused(&store, "boss", "POST", &of("payments"), over, (409, "orders.more_than_due")).await;
        ok(&store, "boss", "POST", &of("payments"), Some(pay("2", "cod", 60_000, None))).await;
        store.steps(&order, &["confirm", "ship", "deliver", "complete"]).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}
