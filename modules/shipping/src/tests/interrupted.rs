//! Máy chủ dừng giữa ba nhịp của một bước: ý định đã ghi, đơn đã đi hay chưa, kiện chưa ghi. Job làm nốt, người bấm lại cũng làm nốt, không gì xảy ra hai lần.

use super::*;
use crate::api::ParcelStatus as Status;
use crate::entity::{Cash, Parcel, Update, cash_state};
use crate::moves::Step;

/// Đặt kiện về đúng lúc vừa ghi ý định `step` thì máy chủ chết.
async fn dies_doing(store: &Store, parcel: &Value, step: &Step) {
    let tenant = store.default_tenant();
    let write = tenant.db().begin_write().await.unwrap();
    let update = write.update::<Parcel>().filter(Parcel::ID.eq(uuid(&id(parcel))));
    let update = update
        .set(Parcel::DOING, Some(serde_json::to_string(step).unwrap()))
        .set(Parcel::DOING_BY, Some(Uuid::from_u128(BOSS)))
        .set(Parcel::DOING_BY_KIND, Some("user".to_owned()))
        .set(Parcel::DOING_AT, Some(Timestamp::now()));
    assert_eq!(update.exec().await.unwrap(), 1);
    write.commit().await.unwrap();
}

#[tokio::test]
async fn job_lam_not() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        // Hai chỗ chết: trước khi đơn nhận, và sau khi đơn đã nhận.
        for order_moved in [false, true] {
            let (order, parcel) = store.packed(&store.own, &pan).await;
            store.app.clock().advance(Duration::from_mins(1));
            let mut step =
                Step::new(Status::Delivered, store.clock().run(async { Timestamp::now() }).await);
            step.collected_minor = Some(130_000);
            step.strict = true;
            store.clock().run(dies_doing(&store, &parcel, &step)).await;
            if order_moved {
                let uri = format!("/orders/{}", id(&order));
                ok(&store, "boss", "POST", &format!("{uri}/ship"), Some(json!({}))).await;
                let body = json!({"delivered_at": step.at});
                ok(&store, "boss", "POST", &format!("{uri}/deliver"), Some(body)).await;
            }
            // Còn mới thì lệnh khác phải chờ.
            store
                .cannot_say(&parcel, json!({"status": "picked_up"}), (409, "shipping.parcel_busy"))
                .await;
            let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
            refused(&store, "boss", "POST", &uri, Some(json!({})), (409, "shipping.parcel_busy"))
                .await;
            pass(&store, Duration::from_mins(20)).await;
            let seen = store.seen(&parcel).await;
            assert_eq!(
                (&seen["status"], &seen["problem"]),
                (&json!("delivered"), &Value::Null),
                "{order_moved}"
            );
            assert_eq!(minor(&store.order_seen(&order).await["amounts"], "paid_minor"), 130_000);
            assert_eq!(store.journey(&parcel).await, ["waiting", "delivered"]);
        }
        assert_eq!(store.stock_of(&pan).await, (7, 0));
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Người bấm lại sau vài phút: lệnh cũ được làm nốt trước, rồi lệnh mới xét trên trạng thái mới.
#[tokio::test]
async fn bam_lai_lam_not() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.app.clock().advance(Duration::from_mins(1));
        let step = Step::new(Status::PickedUp, at("2026-12-20T03:01:00Z"));
        store.clock().run(dies_doing(&store, &parcel, &step)).await;
        store.app.clock().advance(Duration::from_mins(10));
        let done = store.say(&parcel, json!({"status": "delivered"})).await;
        assert_eq!(
            (&done["status"], &done["picked_up_at"]),
            (&json!("delivered"), &json!("2026-12-20T03:01:00Z"))
        );
        assert_eq!(store.journey(&parcel).await, ["waiting", "picked_up", "delivered"]);
        assert_eq!(store.order_seen(&order).await["delivered_at"], "2026-12-20T03:11:00Z");
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Đơn đổi ý giữa chừng: ý định của nhân viên bị đơn từ chối thì kiện đứng yên, không kẹt.
#[tokio::test]
async fn don_tu_choi_y_dinh_cu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        let mut step = Step::new(Status::Delivered, at("2026-12-20T03:00:00Z"));
        step.strict = true;
        store.clock().run(dies_doing(&store, &parcel, &step)).await;
        ok(
            &store,
            "boss",
            "POST",
            &format!("/orders/{}/cancel", id(&order)),
            Some(json!({"reason": "buyer_asked"})),
        )
        .await;
        pass(&store, Duration::from_mins(20)).await;
        pass(&store, Duration::from_days(1)).await;
        assert_eq!(store.seen(&parcel).await["status"], "cancelled");
        assert_eq!(store.stock_of(&pan).await, (9, 0));
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Tiền đã báo mà chưa kịp vào đơn, tin đã ghi mà chưa kịp làm theo: job làm nốt, một lần.
#[tokio::test]
async fn tien_va_tin_dang_do() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let news = json!([{"id": "1", "code": parcel["tracking_code"], "status": "delivered", "at": "2026-12-20T08:00:00Z", "collected": 125_000}]);
        store.tells(news).await;
        // Lùi khoản tiền về trước khi biết đơn đã nhận, và tin về trước khi được đánh dấu xong.
        let tenant = store.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let update = write.update::<Cash>().set(Cash::STATE, cash_state::TO_RECORD.to_owned());
        update.set(Cash::PAYMENT_ID, None).exec().await.unwrap();
        let update = write.update::<Update>().set(Update::STATE, "waiting".to_owned());
        update.set(Update::DONE_AT, None).exec().await.unwrap();
        write.commit().await.unwrap();
        pass(&store, Duration::from_mins(20)).await;
        assert_eq!(store.cash_of(&parcel).await["state"], "recorded");
        assert_eq!(minor(&store.order_seen(&order).await["amounts"], "paid_minor"), 125_000);
        assert_eq!(store.journey(&parcel).await, ["waiting", "delivered"]);
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}
