//! Thông báo và thư: cửa hàng biết đơn mới, người mua biết từng bước, mã mở đơn chỉ đi trong thư gửi cho chính họ.

use super::*;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    use autoxide_testkit::TestApp;

    /// (tên, payload) của mọi event đã ghi, cũ trước.
    pub(super) async fn events(app: &TestApp) -> Vec<(String, String)> {
        autoxide_testkit::all_tenants(app.default_tenant().database())
            .read()
            .sql("SELECT name, CAST(payload AS TEXT) FROM orders_events ORDER BY id")
            .all()
            .await
            .unwrap()
    }
}

async fn later(store: &Store) {
    store.clock().advance(Duration::from_mins(7));
    drain(store).await;
}

#[tokio::test]
async fn khach_vang_lai_nhan_thu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let mailer = store.api::<FakeMailer>().unwrap();
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, key) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        later(&store).await;
        let sent = mailer.to("ada@example.com");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].subject, "Đã nhận đơn hàng DH261220-0001 của bạn");
        assert!(sent[0].text.contains(&key) && sent[0].text.contains("chưa phải là lời chấp nhận"));
        store.steps(&order, &["confirm", "prepare", "ship", "deliver"]).await;
        later(&store).await;
        let sent = mailer.to("ada@example.com");
        let subjects: Vec<&str> = sent[1..].iter().map(|mail| mail.subject.as_str()).collect();
        assert_eq!(subjects.len(), 3, "{subjects:?}");
        for (subject, word) in subjects.iter().zip(["chấp nhận", "trên đường", "đã giao"])
        {
            assert!(subject.contains(word), "{subjects:?}");
        }
        // Chỉ thư đầu mang mã.
        assert!(sent[1..].iter().all(|mail| !mail.text.contains(&key)));
        // Không email thì không có thư nào, và đặt hàng vẫn được.
        mailer.clear();
        store.guest_buys(&[(&pan, 1)], json!({"email": null})).await;
        later(&store).await;
        assert!(mailer.sent().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cua_hang_va_nguoi_dang_nhap_nhan_thong_bao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let notifier = store.api::<FakeNotifier>().unwrap();
        let pan = store.goods("CHAO", 108_000, 9).await;
        let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
        let answered = store.buys("lan", &[(&pan, 1)], json!({})).await;
        store.step(&answered, "cancel").await;
        later(&store).await;
        let kinds = |name: &str| notifier.sent().into_iter().filter(|one| one.kind == name).count();
        assert_eq!((kinds("orders.order_placed"), kinds("orders.order_cancelled")), (2, 1));
        assert_eq!(kinds("orders.new_orders"), 1, "nhiều đơn trong vài phút là một tin");
        assert!(
            store.api::<FakeMailer>().unwrap().sent().is_empty(),
            "có tài khoản thì không gửi thư riêng"
        );
        // Event giao lại lần nữa không thành tin thứ hai: khoá chống trùng do `notifications` giữ, và phải giống nhau.
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let part = store.seen(&order).await["lines"][0]["parts"][0]["id"].clone();
        let body =
            json!({"key": "1", "reason": "damaged", "lines": [{"part_id": part, "quantity": 1}]});
        let mine =
            ok(&store, "lan", "POST", &format!("/orders/me/{}/returns", id(&order)), Some(body))
                .await;
        let uri = format!("/orders/returns/{}/reject", id(&mine["returns"][0]));
        ok(&store, "boss", "POST", &uri, Some(json!({"answer": "x"}))).await;
        later(&store).await;
        assert_eq!((kinds("orders.return_requested"), kinds("orders.return_answered")), (1, 1));
        let all = serde_json::to_string(
            &notifier.sent().iter().map(|one| format!("{one:?}")).collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(
            !all.contains("Example") && !all.contains("example.com"),
            "thông báo không mang dữ liệu cá nhân"
        );
    })
    .await
    .unwrap();
}

/// Không event nào mang tên, liên hệ, địa chỉ, ghi chú: event đi vào nhật ký và webhook.
#[tokio::test]
async fn event_khong_mang_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({"note": "GHICHURIENG"})).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let rows = kit::events(&store).await;
        let names: Vec<&str> = rows.iter().map(|row| row.0.as_str()).collect();
        let steps: Vec<&str> =
            names.into_iter().filter(|name| name.starts_with("orders.order_")).collect();
        assert_eq!(
            steps,
            [
                "orders.order_placed",
                "orders.order_confirmed",
                "orders.order_shipped",
                "orders.order_delivered"
            ]
        );
        for (name, payload) in &rows {
            for private in ["Example", "example.com", "84912345678", "Trang Tien", "GHICHURIENG"] {
                assert!(!payload.contains(private), "{name}: {payload}");
            }
        }
    })
    .await
    .unwrap();
}
