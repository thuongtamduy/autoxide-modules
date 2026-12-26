//! Phản ví dụ của lượt kiểm lệnh đảo và các khoản hoàn qua cổng; mỗi test một điều.

use std::sync::atomic::Ordering;

use super::plugs::plugged;
use super::review3::{online, pay, refund_told, reports, row};
use super::*;
use crate::api::{Orders, PaymentOutcome, PaymentResult, RefundOutcome};

fn why() -> Option<Value> {
    Some(json!({"note": "nhầm"}))
}
fn undo(order: &Value, payment: &Value) -> String {
    format!("/orders/{}/payments/{}/reverse", id(order), id(payment))
}
fn of(order: &Value, what: &str) -> String {
    format!("/orders/{}/{what}", id(order))
}

/// Đơn đã huỷ (hết hạn); tiền tới muộn: nhân viên ghi tay T1, rồi cổng báo đúng T1. Dòng ghi tay là tiền thật, không được đảo.
#[tokio::test]
async fn dao_mat_tien_cong_da_bao() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({}))).await;
        let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        pass(&store, Duration::from_hours(25)).await;
        assert_eq!(row(&store, &order).await.status, "cancelled");
        let hand = ok(
            &store,
            "boss",
            "POST",
            &of(&order, "payments"),
            Some(pay("1", "bank_transfer", due, Some("T1"))),
        )
        .await;
        reports(&store, payment, "T1", due).await.unwrap();
        let (status, _) = call(&store, "boss", "POST", &undo(&order, &hand), why()).await;
        let now = row(&store, &order).await;
        assert_eq!((status.as_u16(), now.paid_minor), (409, due));
    })
    .await
    .unwrap();
}

/// Khoá `a:1` đã dùng; đảo một dòng; khoá `a`.
#[tokio::test]
async fn khoa_dung_nhau() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        let uri = of(&order, "payments");
        ok(&store, "boss", "POST", &uri, Some(pay("a:1", "cod", 10_000, None))).await;
        let wrong = ok(&store, "boss", "POST", &uri, Some(pay("b", "cod", 20_000, None))).await;
        ok(&store, "boss", "POST", &undo(&order, &wrong), why()).await;
        let (status, _) =
            call(&store, "boss", "POST", &uri, Some(pay("a", "cod", 30_000, None))).await;
        assert!(status.is_success());
    })
    .await
    .unwrap();
}

/// Khách trả hai lần (chuyển khoản 130.000 và qua cổng 138.000); số chuyển khoản gõ nhầm 138.000. Đảo rồi thì không ghi lại được 130.000.
#[tokio::test]
async fn dao_roi_khong_ghi_lai_duoc() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({}))).await;
        let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        let uri = of(&order, "payments");
        let wrong =
            ok(&store, "boss", "POST", &uri, Some(pay("1", "bank_transfer", due, Some("FT"))))
                .await;
        reports(&store, payment, "T1", due).await.unwrap();
        assert_eq!(row(&store, &order).await.paid_minor, 2 * due);
        ok(&store, "boss", "POST", &undo(&order, &wrong), why()).await;
        let (status, _) = call(
            &store,
            "boss",
            "POST",
            &uri,
            Some(pay("2", "bank_transfer", due - 8_000, Some("FT"))),
        )
        .await;
        assert!(status.is_success());
    })
    .await
    .unwrap();
}

/// Ghi tay R1, chốt "đã hoàn" R1, rồi biết là không (người chốt lại, hay cổng báo từ chối): phải có đường trả lại tiền cho người mua.
#[tokio::test]
async fn chot_nham_thi_ket() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let mut wrong = Vec::new();
        for (n, how) in ["người chốt lại", "cổng từ chối"].into_iter().enumerate() {
            let order = online(&store, &pan).await;
            ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({})))
                .await;
            let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
            reports(&store, payment, &format!("T{n}"), due).await.unwrap();
            store.step(&order, "cancel").await;
            fakes.gateway.broken.store(true, Ordering::SeqCst);
            let refunds = of(&order, "refunds");
            let g1 = ok(
                &store,
                "boss",
                "POST",
                &refunds,
                Some(json!({"key": "g", "amount_minor": due / 2, "payment_id": payment})),
            )
            .await;
            let hand = ok(
                &store,
                "boss",
                "POST",
                &refunds,
                Some(pay("h", "bank_transfer", due / 2, Some("R1"))),
            )
            .await;
            let settle = format!("{refunds}/{}/settle", id(&g1));
            ok(&store, "boss", "POST", &settle, Some(json!({"refunded": true, "reference": "R1"})))
                .await;
            if n == 0 {
                let no =
                    ok(&store, "boss", "POST", &settle, Some(json!({"refunded": false}))).await;
                assert_eq!(no["status"], "failed");
            } else {
                refund_told(&store, &id(&g1), RefundOutcome::Refused).await.unwrap();
            }
            ok(&store, "boss", "POST", &undo(&order, &hand), why()).await;
            let now = row(&store, &order).await;
            if now.refunded_minor != 0 {
                wrong.push(how);
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    })
    .await
    .unwrap();
}

/// Nợ hoàn từ ngày 0; ghi nhầm đã hoàn; ngày 10 có khoản nợ mới; ngày 20 đảo khoản ghi nhầm. Hạn phải tính từ ngày 0.
#[tokio::test]
async fn moc_phai_hoan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 2)], json!({"payment_method": "bank_transfer"})).await;
        let total = minor(&order["amounts"], "total_minor");
        store.pays(&order, total).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let part = store.seen(&order).await["lines"][0]["parts"][0]["id"].clone();
        let back = async |key: &str| {
            let ask = json!({"order_id": id(&order), "key": key, "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
            let one = ok(&store, "boss", "POST", "/orders/returns", Some(ask)).await;
            ok(&store, "boss", "POST", &format!("/orders/returns/{}/receive", id(&one)), Some(json!({}))).await;
        };
        back("1").await;
        let since = row(&store, &order).await.refund_since.unwrap();
        let typed = ok(&store, "boss", "POST", &of(&order, "refunds"), Some(pay("r", "cod", 100_000, None))).await;
        store.clock().advance(Duration::from_days(10));
        back("2").await;
        store.clock().advance(Duration::from_days(10));
        ok(&store, "boss", "POST", &undo(&order, &typed), why()).await;
        let now = row(&store, &order).await;
        assert_eq!(now.refund_since, Some(since));
    }).await.unwrap();
}

/// Đảo khoản thu nhầm rồi đảo khoản hoàn nhầm: đơn lại đủ tiền thì không còn hạn trả tiền.
#[tokio::test]
async fn han_con_sot() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        let wrong = store.pays(&order, 10_000).await;
        store.pays(&order, 128_000).await;
        let low = json!({"discount": {"amount_minor": 38_000, "label": "x"}});
        ok(&store, "boss", "POST", &of(&order, "lower-price"), Some(low)).await;
        let back =
            ok(&store, "boss", "POST", &of(&order, "refunds"), Some(pay("r", "cod", 38_000, None)))
                .await;
        ok(&store, "boss", "POST", &undo(&order, &wrong), why()).await;
        assert!(row(&store, &order).await.expires_at.is_some());
        ok(&store, "boss", "POST", &undo(&order, &back), why()).await;
        let seen = store.seen(&order).await;
        pass(&store, Duration::from_hours(25)).await;
        assert_eq!(seen["expires_at"], Value::Null);
    })
    .await
    .unwrap();
}

/// Đơn chờ xác nhận, ghi nhầm đã trả, giảm hết giá, đảo khoản thu: đơn 0 đồng chưa ai nhận, có hạn không?
#[tokio::test]
async fn don_0_dong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        let wrong = store.pays(&order, 138_000).await;
        let low = json!({"discount": {"percent": "100", "label": "x"}, "shipping_fee_minor": 0});
        ok(&store, "boss", "POST", &of(&order, "lower-price"), Some(low)).await;
        ok(&store, "boss", "POST", &undo(&order, &wrong), why()).await;
        let now = row(&store, &order).await;
        assert!(now.expires_at.is_some());
    })
    .await
    .unwrap();
}

/// Cổng đã trả 50.000 của lần trả P (nối với dòng ghi tay): P còn hoàn qua cổng được bao nhiêu?
#[tokio::test]
async fn nguon_con_bao_nhieu() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        ok(&store, "boss", "POST", &of(&order, "payments"), Some(pay("c", "cod", 60_000, None)))
            .await;
        ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({}))).await;
        let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        reports(&store, payment, "T1", due).await.unwrap();
        store.step(&order, "cancel").await;
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let refunds = of(&order, "refunds");
        let g1 = ok(
            &store,
            "boss",
            "POST",
            &refunds,
            Some(json!({"key": "g", "amount_minor": 50_000, "payment_id": payment})),
        )
        .await;
        ok(&store, "boss", "POST", &refunds, Some(pay("h", "bank_transfer", 50_000, Some("R1"))))
            .await;
        refund_told(&store, &id(&g1), RefundOutcome::Refunded { reference: "R1".into() })
            .await
            .unwrap();
        let (s, _) = call(
            &store,
            "boss",
            "POST",
            &refunds,
            Some(json!({"key": "g2", "amount_minor": due, "payment_id": payment})),
        )
        .await;
        assert!(!s.is_success());
    })
    .await
    .unwrap();
}

/// Như test e, đường của cổng: người chốt nhầm "đã hoàn", nợ mới tới sau, cổng báo từ chối.
#[tokio::test]
async fn moc_phai_hoan_qua_cong() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.buys("lan", &[(&pan, 2)], json!({"payment_method": "fakepay", "shipping_method": "nhanh"})).await;
        ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({}))).await;
        let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        reports(&store, payment, "T1", due).await.unwrap();
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let part = store.seen(&order).await["lines"][0]["parts"][0]["id"].clone();
        let back = async |key: &str| {
            let ask = json!({"order_id": id(&order), "key": key, "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
            let one = ok(&store, "boss", "POST", "/orders/returns", Some(ask)).await;
            ok(&store, "boss", "POST", &format!("/orders/returns/{}/receive", id(&one)), Some(json!({}))).await;
        };
        back("1").await;
        let since = row(&store, &order).await.refund_since.unwrap();
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let refunds = of(&order, "refunds");
        let g1 = ok(&store, "boss", "POST", &refunds, Some(json!({"key": "g", "amount_minor": 100_000, "payment_id": payment}))).await;
        ok(&store, "boss", "POST", &format!("{refunds}/{}/settle", id(&g1)), Some(json!({"refunded": true, "reference": "R9"}))).await;
        store.clock().advance(Duration::from_days(10));
        back("2").await;
        refund_told(&store, &id(&g1), RefundOutcome::Refused).await.unwrap();
        let now = row(&store, &order).await;
        assert_eq!(now.refund_since, Some(since));
    }).await.unwrap();
}

/// Mọi đường mà cổng báo đúng lần chuyển đã ghi tay SAU khi phiên trả tiền của nó đóng: dòng ghi tay là tiền thật, không đảo được.
#[tokio::test]
async fn cong_xac_nhan_khi_phien_da_dong() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        for first in ["hỏng", "T2"] {
            let order = online(&store, &pan).await;
            let to_pay = format!("/orders/me/{}/pay", id(&order));
            ok(&store, "lan", "POST", &to_pay, Some(json!({}))).await;
            let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
            let number = format!("T1-{first}");
            let body = pay("1", "bank_transfer", due, Some(&number));
            let hand = ok(&store, "boss", "POST", &of(&order, "payments"), Some(body)).await;
            if first == "T2" {
                reports(&store, payment, "T2", due).await.unwrap();
            } else {
                let result = PaymentResult::new(payment, "x", PaymentOutcome::Failed);
                let orders = store.api::<dyn Orders>().unwrap();
                orders.payment_result(&store.default_tenant(), "fakepay", result).await.unwrap();
            }
            reports(&store, payment, &number, due).await.unwrap();
            let why_not = (409, "orders.payment_not_reversible");
            refused(&store, "boss", "POST", &undo(&order, &hand), why(), why_not).await;
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đã nối với dòng ghi tay rồi đảo dòng đó: cổng báo đã hoàn thì tính ở chính khoản của cổng.
#[tokio::test]
async fn dao_dong_da_noi_roi_cong_bao() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let to_pay = format!("/orders/me/{}/pay", id(&order));
        ok(&store, "lan", "POST", &to_pay, Some(json!({}))).await;
        let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        reports(&store, payment, "T1", due).await.unwrap();
        store.step(&order, "cancel").await;
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let refunds = of(&order, "refunds");
        let ask = json!({"key": "g", "amount_minor": due / 2, "payment_id": payment});
        let g1 = ok(&store, "boss", "POST", &refunds, Some(ask)).await;
        let hand = pay("h", "bank_transfer", due / 2, Some("R1"));
        let hand = ok(&store, "boss", "POST", &refunds, Some(hand)).await;
        let settle = format!("{refunds}/{}/settle", id(&g1));
        let yes = json!({"refunded": true, "reference": "R1"});
        ok(&store, "boss", "POST", &settle, Some(yes)).await;
        ok(&store, "boss", "POST", &undo(&order, &hand), why()).await;
        // Người đó vẫn nói cổng đã hoàn: tính ở khoản của cổng, không thành chưa hoàn.
        assert_eq!(row(&store, &order).await.refunded_minor, due / 2);
        for _ in 0..2 {
            let told = RefundOutcome::Refunded { reference: "R1".into() };
            refund_told(&store, &id(&g1), told).await.unwrap();
            assert_eq!(row(&store, &order).await.refunded_minor, due / 2);
        }
        // Cổng đã nói: người không nói ngược lại được.
        let no = Some(json!({"refunded": false}));
        refused(&store, "boss", "POST", &settle, no, (409, "orders.payment_conflict")).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Người nối nhầm khoản của cổng với dòng ghi tay R1; cổng báo đã hoàn bằng số khác: tiền đi hai lần, sổ phải ghi hai, và dòng ghi tay vẫn đảo được.
#[tokio::test]
async fn cong_bao_so_khac() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let to_pay = format!("/orders/me/{}/pay", id(&order));
        ok(&store, "lan", "POST", &to_pay, Some(json!({}))).await;
        let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        reports(&store, payment, "T1", due).await.unwrap();
        store.step(&order, "cancel").await;
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let refunds = of(&order, "refunds");
        let ask = json!({"key": "g", "amount_minor": due / 2, "payment_id": payment});
        let g1 = ok(&store, "boss", "POST", &refunds, Some(ask)).await;
        let hand = pay("h", "bank_transfer", due / 2, Some("R1"));
        let hand = ok(&store, "boss", "POST", &refunds, Some(hand)).await;
        let yes = json!({"refunded": true, "reference": "R1"});
        ok(&store, "boss", "POST", &format!("{refunds}/{}/settle", id(&g1)), Some(yes)).await;
        for _ in 0..2 {
            let told = RefundOutcome::Refunded { reference: "R2".into() };
            refund_told(&store, &id(&g1), told).await.unwrap();
            assert_eq!(row(&store, &order).await.refunded_minor, due / 2 * 2);
        }
        ok(&store, "boss", "POST", &undo(&order, &hand), why()).await;
        assert_eq!(row(&store, &order).await.refunded_minor, due / 2);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Nợ ngày 0; H ghi nhầm (ngày 0); nợ mới ngày 10, nhờ cổng G; người nối G với H; đảo H; cổng từ chối: hạn từ ngày 0?
#[tokio::test]
async fn moc_khi_dao_dong_dang_noi() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.buys("lan", &[(&pan, 2)], json!({"payment_method": "fakepay", "shipping_method": "nhanh"})).await;
        ok(&store, "lan", "POST", &format!("/orders/me/{}/pay", id(&order)), Some(json!({}))).await;
        let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        reports(&store, payment, "T1", due).await.unwrap();
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let part = store.seen(&order).await["lines"][0]["parts"][0]["id"].clone();
        let back = async |key: &str| {
            let ask = json!({"order_id": id(&order), "key": key, "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
            let one = ok(&store, "boss", "POST", "/orders/returns", Some(ask)).await;
            ok(&store, "boss", "POST", &format!("/orders/returns/{}/receive", id(&one)), Some(json!({}))).await;
        };
        back("1").await;
        let since = row(&store, &order).await.refund_since;
        let refunds = of(&order, "refunds");
        let h = ok(&store, "boss", "POST", &refunds, Some(pay("h", "bank_transfer", 100_000, Some("R1")))).await;
        store.clock().advance(Duration::from_days(10));
        back("2").await;
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let g = ok(&store, "boss", "POST", &refunds, Some(json!({"key": "g", "amount_minor": 100_000, "payment_id": payment}))).await;
        ok(&store, "boss", "POST", &format!("{refunds}/{}/settle", id(&g)), Some(json!({"refunded": true, "reference": "R1"}))).await;
        ok(&store, "boss", "POST", &undo(&order, &h), why()).await;
        refund_told(&store, &id(&g), RefundOutcome::Refused).await.unwrap();
        let now = row(&store, &order).await;
        assert_eq!((now.refunded_minor, now.refund_since), (0, since));
    }).await.unwrap();
}

/// Cổng báo đã hoàn mà không nêu số: vẫn là lần chuyển đã nối với dòng ghi tay, không tính lần nữa. Không có dòng nào nối thì ghi là đã hoàn, không có số.
#[tokio::test]
async fn cong_khong_neu_so() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        for (linked, number) in [(true, ""), (true, "  "), (false, " ")] {
            fakes.gateway.broken.store(false, Ordering::SeqCst);
            let order = online(&store, &pan).await;
            let to_pay = format!("/orders/me/{}/pay", id(&order));
            ok(&store, "lan", "POST", &to_pay, Some(json!({}))).await;
            let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
            reports(&store, payment, &format!("T{}", id(&order)), due).await.unwrap();
            store.step(&order, "cancel").await;
            fakes.gateway.broken.store(true, Ordering::SeqCst);
            let refunds = of(&order, "refunds");
            let ask = json!({"key": "g", "amount_minor": due / 2, "payment_id": payment});
            let g1 = ok(&store, "boss", "POST", &refunds, Some(ask)).await;
            if linked {
                let hand = pay("h", "bank_transfer", due / 2, Some("R1"));
                ok(&store, "boss", "POST", &refunds, Some(hand)).await;
                let yes = json!({"refunded": true, "reference": "R1"});
                let settle = format!("{refunds}/{}/settle", id(&g1));
                ok(&store, "boss", "POST", &settle, Some(yes)).await;
            }
            for _ in 0..2 {
                let told = RefundOutcome::Refunded { reference: number.into() };
                refund_told(&store, &id(&g1), told).await.unwrap();
                let now = row(&store, &order).await;
                assert_eq!((now.refunded_minor, now.refunding_minor), (due / 2, 0));
                assert!(now.refund_since.is_some());
            }
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Nhân viên chốt "đã hoàn, R9"; cổng xác nhận mà không nêu số: số R9 còn nguyên, nên ghi tay R9 sau đó vẫn là chính khoản này.
#[tokio::test]
async fn cong_khong_neu_so_giu_so_da_chot() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = online(&store, &pan).await;
        let to_pay = format!("/orders/me/{}/pay", id(&order));
        ok(&store, "lan", "POST", &to_pay, Some(json!({}))).await;
        let (payment, due) = *fakes.gateway.started.lock().unwrap().last().unwrap();
        reports(&store, payment, "T1", due).await.unwrap();
        store.step(&order, "cancel").await;
        fakes.gateway.broken.store(true, Ordering::SeqCst);
        let refunds = of(&order, "refunds");
        let ask = json!({"key": "g", "amount_minor": due / 2, "payment_id": payment});
        let g1 = ok(&store, "boss", "POST", &refunds, Some(ask)).await;
        let yes = json!({"refunded": true, "reference": "R9"});
        ok(&store, "boss", "POST", &format!("{refunds}/{}/settle", id(&g1)), Some(yes)).await;
        let told = RefundOutcome::Refunded { reference: String::new() };
        refund_told(&store, &id(&g1), told).await.unwrap();
        let hand = pay("h", "bank_transfer", due / 2, Some("R9"));
        let same = ok(&store, "boss", "POST", &refunds, Some(hand)).await;
        assert_eq!(id(&same), id(&g1));
        assert_eq!(row(&store, &order).await.refunded_minor, due / 2);
        audit(&store).await;
    })
    .await
    .unwrap();
}
