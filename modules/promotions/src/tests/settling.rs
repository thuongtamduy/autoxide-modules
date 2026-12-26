//! Lấy lượt, trả lượt khi mọi thứ không thuận: gọi lại, trả trước khi lấy, máy chủ dừng giữa chừng, event tới lộn xộn hay không tới.

use autoxide_kernel::currency::Currency;
use orders::api::{AppliedDiscount, DiscountUse, Discounts};

use super::*;
use crate::entity::use_status::{HELD, RELEASED, USED};
use crate::offers::plug::Plug;
use crate::uses::reference;

/// Phần cắm vào `orders`, gọi thẳng như `orders` gọi.
fn plug(store: &Store) -> Plug {
    Plug(service(store))
}

async fn take(store: &Store, plug: &Plug, order: Uuid, programs: &[&str]) -> Result<(), String> {
    let applied: Vec<AppliedDiscount> = programs
        .iter()
        .map(|id| AppliedDiscount::new(Some(reference(uuid(id), None)), 10_000, Some(100_000)))
        .collect();
    let uses = DiscountUse::new(root(store), Currency::VND, 90_000, &applied);
    let done = plug.take(&store.default_tenant(), order, uses).await;
    done.map_err(|error| error.code().to_owned())
}

async fn state(store: &Store, order: Uuid) -> Option<(String, bool)> {
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    let row = read.find::<UsedOrder>().filter(UsedOrder::ID.eq(order)).one().await.unwrap();
    row.map(|row| (row.status, row.placed))
}

#[tokio::test]
async fn lay_va_tra_nhieu_lan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (one, two) =
            (store.runs(json!({"max_uses": 1})).await, store.runs(json!({"max_uses": 2})).await);
        let (plug, order, tenant) = (plug(&store), Uuid::now_v7(), store.default_tenant());
        for _ in 0..3 {
            assert_eq!(take(&store, &plug, order, &[&one, &two]).await, Ok(()));
        }
        assert_eq!(
            (counted(&store, &one).await, counted(&store, &two).await),
            ((1, 10_000), (1, 10_000))
        );
        // Một trong hai đã hết: không lấy cái nào cả.
        let other = Uuid::now_v7();
        assert_eq!(
            take(&store, &plug, other, &[&one, &two]).await,
            Err("promotions.offer_changed".to_owned())
        );
        assert_eq!((counted(&store, &two).await.0, state(&store, other).await), (1, None));
        for _ in 0..3 {
            plug.release(&tenant, order).await.unwrap();
        }
        assert_eq!((counted(&store, &one).await, counted(&store, &two).await), ((0, 0), (0, 0)));
        // Đã trả thì chính đơn đó không lấy lại được; đơn khác thì được.
        assert_eq!(
            take(&store, &plug, order, &[&one]).await,
            Err("promotions.offer_changed".to_owned())
        );
        assert_eq!(take(&store, &plug, other, &[&one, &two]).await, Ok(()));
        // Lệnh trả tới TRƯỚC lệnh lấy.
        let lost = Uuid::now_v7();
        plug.release(&tenant, lost).await.unwrap();
        assert_eq!(
            take(&store, &plug, lost, &[&two]).await,
            Err("promotions.offer_changed".to_owned())
        );
        assert_eq!(audit_tenant(&tenant).await, 2);
        // Dấu của nó tự bị dọn sau vài ngày; sổ thật thì không.
        pass(&store, Duration::from_days(8)).await;
        assert_eq!(
            (state(&store, lost).await, state(&store, order).await.map(|one| one.0)),
            (None, Some(RELEASED.to_owned()))
        );
    })
    .await
    .unwrap();
}

/// Lấy lượt xét lại mọi điều kiện: đã dừng, đã tắt ở nơi bán, hết hạn thì không cho nữa dù lúc xem còn được.
#[tokio::test]
async fn lay_luot_xet_lai_dieu_kien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let program = store.runs(json!({})).await;
        let plug = plug(&store);
        let changed = Err("promotions.offer_changed".to_owned());
        let root = root(&store).as_uuid();
        let switch = async |on: bool| {
            let body = json!({"enabled": on, "reason": "other"});
            ok(
                &store,
                "boss",
                "PUT",
                &format!("/promotions/units/{root}/programs/{program}"),
                Some(body),
            )
            .await
        };
        switch(false).await;
        assert_eq!(take(&store, &plug, Uuid::now_v7(), &[&program]).await, changed);
        switch(true).await;
        assert_eq!(take(&store, &plug, Uuid::now_v7(), &[&program]).await, Ok(()));
        store.clock().set(at(CLOSING));
        assert_eq!(take(&store, &plug, Uuid::now_v7(), &[&program]).await, changed);
        assert_eq!(
            take(&store, &plug, Uuid::now_v7(), &[&Uuid::now_v7().to_string()]).await,
            changed
        );
        assert_eq!(audit_tenant(&store.default_tenant()).await, 1);
    })
    .await
    .unwrap();
}

/// Máy chủ dừng sau khi lấy lượt, đơn không bao giờ thành: job mỗi giờ trả lượt. Lần đặt còn mới thì chưa đụng tới.
#[tokio::test]
async fn lan_dat_bo_do_thi_tu_tra() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let program = store.runs(json!({"max_uses": 1})).await;
        let (plug, order) = (plug(&store), Uuid::now_v7());
        take(&store, &plug, order, &[&program]).await.unwrap();
        store.clock().advance(Duration::from_mins(50));
        drain(&store).await;
        assert_eq!(state(&store, order).await, Some((HELD.to_owned(), false)));
        pass(&store, Duration::from_mins(70)).await;
        assert_eq!(state(&store, order).await, Some((RELEASED.to_owned(), false)));
        assert_eq!(counted(&store, &program).await, (0, 0));
        assert_eq!(
            take(&store, &plug, order, &[&program]).await,
            Err("promotions.offer_changed".to_owned())
        );
    })
    .await
    .unwrap();
}

/// Đơn tự hết hạn (người bán không trả lời) cũng trả lượt, như đơn bị huỷ.
#[tokio::test]
async fn don_het_han_tra_luot() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({"max_uses": 1})).await;
        let order = store.guest_buys(&[(&pan, 1)], json!({})).await;
        drain(&store).await;
        assert_eq!(state(&store, uuid(&id(&order))).await, Some((HELD.to_owned(), true)));
        store.clock().advance(Duration::from_hours(73));
        drain(&store).await;
        assert_eq!(store.seen(&order).await["status"], "cancelled");
        assert_eq!(counted(&store, &program).await, (0, 0));
        assert_eq!(audit(&store).await, 0);
    })
    .await
    .unwrap();
}

/// Event tới trễ, tới hai lần, sai thứ tự: sổ theo đơn, không theo event. Event mất hẳn thì lượt đầu ngày khớp lại.
#[tokio::test]
async fn event_lon_xon_hay_mat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({})).await;
        let service = service(&store);
        let tenant = store.default_tenant();
        let (one, two) = (
            store.guest_buys(&[(&pan, 1)], json!({})).await,
            store.guest_buys(&[(&pan, 1)], json!({})).await,
        );
        let ids = [uuid(&id(&one)), uuid(&id(&two))];
        // Huỷ mà chưa event nào được giao: event "vừa đặt" tới sau khi đơn đã huỷ không giữ lại lượt.
        let cancel = Some(json!({"reason": "buyer_asked"}));
        ok(&store, "boss", "POST", &format!("/orders/{}/cancel", id(&one)), cancel).await;
        for _ in 0..3 {
            service.order_changed(&tenant, ids[0]).await.unwrap();
        }
        assert_eq!(state(&store, ids[0]).await, Some((RELEASED.to_owned(), true)));
        drain(&store).await;
        assert_eq!(state(&store, ids[0]).await, Some((RELEASED.to_owned(), true)));
        assert_eq!(counted(&store, &program).await, (1, 10_000));
        // Đơn kia giao xong; làm như event của nó chưa từng tới: đưa sổ về "đang giữ" rồi để lượt đầu ngày khớp lại.
        for step in ["confirm", "ship", "deliver"] {
            store.step(&two, step).await;
        }
        assert_eq!(state(&store, ids[1]).await, Some((USED.to_owned(), true)));
        forget_status(&store, ids[1]).await;
        pass(&store, Duration::from_days(1)).await;
        assert_eq!(state(&store, ids[1]).await, Some((USED.to_owned(), true)));
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Lượt bị trả nhầm (job chạy lúc lần đặt đứng quá lâu) mà đơn vẫn thành: đơn đang có khoản giảm nên phải được đếm lại.
#[tokio::test]
async fn tra_nham_thi_dem_lai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({})).await;
        let order = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let own = uuid(&id(&order));
        plug(&store).release(&store.default_tenant(), own).await.unwrap();
        assert_eq!(counted(&store, &program).await, (0, 0));
        drain(&store).await;
        assert_eq!(
            (state(&store, own).await, counted(&store, &program).await),
            (Some((HELD.to_owned(), true)), (1, 10_000))
        );
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Đưa sổ của đơn `order` về "đang giữ", như thể event giao hàng chưa từng tới.
async fn forget_status(app: &TestApp, order: Uuid) {
    let tenant = app.default_tenant();
    let write = tenant.db().begin_write().await.unwrap();
    let held = use_status::HELD.to_owned();
    let update = write.update::<UsedOrder>().set(UsedOrder::STATUS, held.clone());
    update.filter(UsedOrder::ID.eq(order)).exec().await.unwrap();
    let update = write.update::<Use>().set(Use::STATUS, held);
    update.filter(Use::ORDER_ID.eq(order)).exec().await.unwrap();
    write.commit().await.unwrap();
}
