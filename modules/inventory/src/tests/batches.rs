//! Lượt chạy theo lô: một bản ghi hỏng thì ghi lại rồi đi tiếp, không chặn bản ghi sau nó; đối soát nói ra chỗ lệch.

use std::sync::Mutex;

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::Notifier;
use autoxide_notifications::api::testing::FakeNotifier;

use self::faulty::Faulty;
use super::*;
use crate::api::HoldStatus;
use crate::entity::Reservation;

/// Ghi thẳng số giữ của dòng tồn và của lô, như thể có lỗi ở đâu đó: chuyện không bao giờ được xảy ra.
async fn force_reserved(tenant: &TenantContext, variant: &str, stock: i64, lot: i64) {
    let write = tenant.db().begin_write().await.unwrap();
    let update = write.update::<Stock>().set(Stock::RESERVED, stock);
    update.filter(Stock::VARIANT_ID.eq(uuid(variant))).exec().await.unwrap();
    let update = write.update::<Lot>().set(Lot::RESERVED, lot);
    update.filter(Lot::VARIANT_ID.eq(uuid(variant))).exec().await.unwrap();
    write.commit().await.unwrap();
}

/// Dữ liệu hỏng từ bản trước: lần giữ khác đã ăn mất số giữ của lô. Lần còn lại vẫn đóng được, và lô hết lệch.
#[tokio::test]
async fn lo_thieu_so_giu_van_nha_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 5)).await;
        for key in ["orders:1", "orders:2"] {
            hold(&app, key, &[of(&pan, 2)]).await;
        }
        force_reserved(&tenant, &pan, 1, 1).await;
        assert_eq!(holds_adrift(&tenant).await.unwrap().len(), 1);
        for key in ["orders:1", "orders:2"] {
            let gone = orders(&app).release(&tenant, Actor::system(), named(key)).await.unwrap();
            assert_eq!(gone.status, HoldStatus::Released);
        }
        assert_eq!(numbers(&app, &house, &pan).await, (5, 0, 5));
        assert_eq!(holds_adrift(&tenant).await.unwrap(), []);
    })
    .await
    .unwrap();
}

/// Lần giữ hỏng đứng đầu lượt: mọi lần quá hạn sau nó vẫn được nhả, đối soát nêu đúng lô lệch, và lần hỏng được thử lại chứ không chạy mỗi phút.
#[tokio::test]
async fn mot_lan_giu_hong_khong_chan_lan_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        for variant in [&pan, &lid] {
            post(&app, receipt(&house, variant, 5)).await;
        }
        let start = Timestamp::now();
        for (key, variant) in [("orders:hong", &pan), ("orders:1", &lid), ("orders:2", &lid)] {
            let lines = [of(variant, 2)];
            let request = HoldRequest::new(named(key), root(&app), &lines);
            let request = request.until(start + Duration::from_mins(10));
            let held = orders(&app).hold(&tenant, Actor::system(), request).await.unwrap();
            assert!(matches!(held, Held::Held(_)));
        }
        audit(&app).await;
        force_reserved(&tenant, &pan, 0, 0).await;
        let adrift = holds_adrift(&tenant).await.unwrap();
        let numbers_of: Vec<_> = adrift.iter().map(|lot| (lot.reserved, lot.by_lines)).collect();
        assert_eq!(numbers_of, [(0, 2)]);
        force_reserved(&tenant, &pan, 0, 2).await;

        app.clock().set(start + Duration::from_mins(12));
        drain(&app).await;
        let status = async |key: &str| {
            orders(&app).find_hold(&tenant, named(key)).await.unwrap().unwrap().status
        };
        assert_eq!(status("orders:hong").await, HoldStatus::Held);
        for key in ["orders:1", "orders:2"] {
            assert_eq!(status(key).await, HoldStatus::Expired);
        }
        assert_eq!(numbers(&app, &house, &lid).await, (5, 0, 5));

        force_reserved(&tenant, &pan, 2, 2).await;
        app.clock().set(start + Duration::from_mins(28));
        drain(&app).await;
        assert_eq!(status("orders:hong").await, HoldStatus::Expired);
        audit(&app).await;
    })
    .await
    .unwrap();
}

fn service(app: &TestApp) -> crate::service::InventoryService {
    crate::service::InventoryService {
        catalog: app.api::<dyn ::catalog::api::Catalog>().unwrap(),
        outbox: autoxide_kernel::event::Outbox::standalone("inventory", crate::events::all()),
        jobs: autoxide_kernel::job::JobQueue::new("inventory"),
    }
}

/// Tóm tắt của lần giữ bị sai: đọc ra vẫn đúng (tính từ các dòng), và đối soát ghi lại cho đúng.
#[tokio::test]
async fn doi_soat_ghi_lai_tom_tat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 9)).await;
        for key in ["orders:giu", "orders:tru", "orders:nha"] {
            hold(&app, key, &[of(&pan, 1)]).await;
        }
        orders(&app).commit(&tenant, Actor::system(), named("orders:tru")).await.unwrap();
        orders(&app).release(&tenant, Actor::system(), named("orders:nha")).await.unwrap();
        let stored = async || {
            let read = tenant.db().read_latest();
            let rows = read.find::<Reservation>().order_asc(Reservation::ID).all().await.unwrap();
            rows.into_iter().map(|row| row.status).collect::<Vec<_>>()
        };
        let right = ["held", "committed", "released"].map(str::to_owned);
        assert_eq!(stored().await, right);
        for wrong in ["held", "committed", "released", "expired"] {
            let write = tenant.db().begin_write().await.unwrap();
            let update = write.update::<Reservation>();
            update.set(Reservation::STATUS, wrong.to_owned()).exec().await.unwrap();
            write.commit().await.unwrap();
            let seen = orders(&app).find_hold(&tenant, named("orders:tru")).await.unwrap();
            assert_eq!(seen.unwrap().status, HoldStatus::Committed);
            service(&app).check_holds(&tenant).await.unwrap();
            assert_eq!(stored().await, right, "{wrong}");
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Trả mã lỗi của module `notifications`: khối `mod … {}` ngay trong file là dạng luật `error-code-prefix` nhận là mã test.
#[cfg(test)]
mod faulty {
    use std::sync::Mutex;

    use autoxide_kernel::error::Error;
    use autoxide_kernel::tenancy::TenantId;
    use autoxide_notifications::api::testing::FakeNotifier;
    use autoxide_notifications::api::{
        Notification, NotificationKind, Notifier, Outcome, Recipient,
    };
    use uuid::Uuid;

    /// Mỗi tin chỉ nhận một nút, và nút `broken` thì đang hỏng.
    pub(super) struct Faulty {
        pub(super) sent: FakeNotifier,
        pub(super) broken: Mutex<Option<Uuid>>,
    }

    #[autoxide_kernel::async_trait]
    impl Notifier for Faulty {
        fn declare(&self, kind: NotificationKind) -> Result<(), Error> {
            self.sent.declare(kind)
        }

        async fn notify(&self, tenant: TenantId, message: Notification) -> Result<Outcome, Error> {
            if let Recipient::HoldersAcross(to) = &message.recipient {
                if to.units.len() > 1 {
                    return Err(Error::conflict("notifications.group_too_large", "Too many."));
                }
                if *self.broken.lock().unwrap() == Some(to.units[0].unit) {
                    return Err(Error::internal("the notifier is out of order"));
                }
            }
            self.sent.notify(tenant, message).await
        }
    }
}

/// Một phần của tin không gửi được: phần kia vẫn tới, và lượt chạy lại gửi nốt đúng phần thiếu.
#[tokio::test]
async fn mot_tin_hong_khong_chan_tin_khac() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(Faulty { sent: FakeNotifier::new(), broken: Mutex::new(None) });
        let app = builder(test).provide::<dyn Notifier>(notifier.clone()).build().await.unwrap();
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        let start = Timestamp::parse_rfc3339("2027-06-01T03:05:00Z").unwrap();
        app.clock().set(start);
        let pan = goods(&app, "CHAO").await;
        for (code, unit) in [("A", tree.a), ("B", tree.b)] {
            let house = warehouse(&app, code, json!({"org_id": unit.as_uuid()})).await;
            post(&app, receipt(&house, &pan, 5)).await;
            post(&app, adjustment(&house, &pan, -5)).await;
        }
        // Phần đi đầu tiên là phần hỏng.
        *notifier.broken.lock().unwrap() = Some(tree.a.as_uuid().min(tree.b.as_uuid()));
        deliver(&app).await;
        app.clock().set(start + Duration::from_mins(60));
        drain(&app).await;
        assert_eq!(notifier.sent.sent().len(), 1);
        *notifier.broken.lock().unwrap() = None;
        for minutes in [70, 90, 120] {
            app.clock().set(start + Duration::from_mins(minutes));
            drain(&app).await;
        }
        assert_eq!(notifier.sent.sent().len(), 2);
    })
    .await
    .unwrap();
}

/// Cửa hàng lớn: đối soát vẫn nhanh. Bản đầu dùng `IN` trong `OR` và không chạy xong trên PostgreSQL ở cỡ này.
#[tokio::test]
async fn doi_soat_cua_hang_lon() {
    TestDatabase::run(async |test| {
        const HOLDS: usize = 100_000;
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 5)).await;
        hold(&app, "orders:mau", &[of(&pan, 1)]).await;
        orders(&app).release(&tenant, Actor::system(), named("orders:mau")).await.unwrap();
        let read = tenant.db().read_latest();
        let sample = read.find::<Reservation>().one().await.unwrap().unwrap();
        let line = read.find::<ReservationLine>().one().await.unwrap().unwrap();
        let ids: Vec<Uuid> = (0..HOLDS).map(|_| Uuid::now_v7()).collect();
        for (page, ids) in ids.chunks(1000).enumerate() {
            let status =
                |at: usize| ["committed", "released", "expired"][(page + at) % 3].to_owned();
            let rows = ids.iter().enumerate().map(|(at, id)| Reservation {
                id: *id,
                key: id.to_string(),
                status: status(at),
                ..sample.clone()
            });
            let lines = ids.iter().enumerate().flat_map(|(at, id)| {
                let line =
                    ReservationLine { reservation_id: *id, status: status(at), ..line.clone() };
                [line.clone(), line].map(|line| ReservationLine { id: Uuid::now_v7(), ..line })
            });
            let write = tenant.db().begin_write().await.unwrap();
            write.insert_many(rows).exec().await.unwrap();
            write.insert_many(lines).exec().await.unwrap();
            write.commit().await.unwrap();
        }
        let started = std::time::Instant::now();
        service(&app).check_holds(&tenant).await.unwrap();
        // Thật ra dưới một giây; `statement_timeout` của core là 60 giây.
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    })
    .await
    .unwrap();
}
