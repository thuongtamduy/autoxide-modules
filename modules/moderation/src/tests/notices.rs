//! Thông báo gộp: đúng nhóm người, một tin cho cả đợt, không nêu tên hàng.

use std::sync::Mutex;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_notifications::api::{Notification, NotificationKind, Notifier, Outcome, Recipient};

use super::*;
use crate::entity::State;

#[tokio::test]
async fn gop_mot_tin_moi_nut_moi_ngay() {
    TestDatabase::run(async |test| {
        let shelf = Arc::new(Shelf::default());
        let notifier = Arc::new(FakeNotifier::new());
        let app =
            builder(test, &shelf).provide::<dyn Notifier>(notifier.clone()).build().await.unwrap();
        assert_eq!(notifier.kinds(), ["moderation.items_waiting", "moderation.ai_stopped"]);
        let tenant = app.default_tenant();
        app.clock().set(Timestamp::now());
        let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        let top = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), north, top, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), south, top, 8).await.unwrap();
        write.commit().await.unwrap();

        for n in 0..3 {
            let id = shelf.put(&tenant, north.as_uuid(), &format!("Pod SECRET {n}"));
            saved(&tenant, id).await;
        }
        settle(&app).await;
        // Chờ gộp: chưa gửi gì.
        assert_eq!(notifier.calls().len(), 0);
        app.clock().advance(Duration::from_mins(11));
        settle(&app).await;
        // Một tin, chỉ nêu nút có hàng (người ở nút trên cũng nhận); nút nam không có gì thì không ai ở đó được báo.
        let groups = |sent: &[Notification]| -> Vec<Uuid> {
            let [Notification { recipient: Recipient::HoldersAcross(group), .. }] = sent else {
                panic!("{sent:?}")
            };
            assert_eq!(group.permission, "moderation.read");
            assert!(group.inherited && !group.below && !group.members);
            group.units.iter().map(|share| share.unit).collect()
        };
        assert_eq!(groups(&notifier.sent()), [north.as_uuid()]);
        assert!(!format!("{:?}", notifier.sent()).contains("SECRET"));

        // Trong ngày có thêm hàng: không gửi ngay, gộp tới 24 giờ sau lần trước.
        notifier.clear();
        let id = shelf.put(&tenant, south.as_uuid(), "Vape");
        saved(&tenant, id).await;
        app.clock().advance(Duration::from_hours(5));
        settle(&app).await;
        assert_eq!(notifier.calls().len(), 0);
        app.clock().advance(Duration::from_hours(20));
        settle(&app).await;
        // Chỉ thứ MỚI từ lần báo trước: nút bắc không được báo lại.
        assert_eq!(groups(&notifier.sent()), [south.as_uuid()]);

        // Đã xem xong trước giờ báo: không gửi.
        notifier.clear();
        let id = shelf.put(&tenant, south.as_uuid(), "Shisha");
        saved(&tenant, id).await;
        settle(&app).await;
        shelf.remove(&tenant, id);
        saved(&tenant, id).await;
        app.clock().advance(Duration::from_hours(30));
        settle(&app).await;
        assert_eq!(notifier.calls().len(), 0);
        // Lượt không có gì để báo cũng nhường chỗ cho lượt sau.
        let id = shelf.put(&tenant, south.as_uuid(), "Vape mới");
        saved(&tenant, id).await;
        settle(&app).await;
        app.clock().advance(Duration::from_mins(11));
        settle(&app).await;
        assert_eq!(notifier.sent().len(), 1);
    })
    .await
    .unwrap();
}

type Once = Box<dyn FnOnce() + Send>;

/// Chạy một việc đúng lúc tin đầu tiên đang được gửi.
#[derive(Default)]
struct Busy {
    fake: FakeNotifier,
    during: Mutex<Option<Once>>,
}

#[autoxide_kernel::async_trait]
impl Notifier for Busy {
    fn declare(&self, kind: NotificationKind) -> Result<(), Error> {
        self.fake.declare(kind)
    }

    async fn notify(&self, tenant: TenantId, one: Notification) -> Result<Outcome, Error> {
        let during = self.during.lock().unwrap().take();
        if let Some(during) = during {
            during();
        }
        self.fake.notify(tenant, one).await
    }
}

/// Mục cuối cùng mở ra trong lúc job đang gửi: không có mục nào sau nó để kéo theo, mà vẫn phải được báo ở lượt sau, đúng một lượt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn muc_mo_trong_luc_dang_gui_khong_bi_sot() {
    TestDatabase::run(async |test| {
        let shelf = Arc::new(Shelf::default());
        let busy = Arc::new(Busy::default());
        let app = builder(test, &shelf).provide::<dyn Notifier>(busy.clone()).build().await;
        let app = Arc::new(app.unwrap());
        let tenant = app.default_tenant();
        app.clock().set(Timestamp::now());
        let first = shelf.put(&tenant, root(&app), "Pod");
        saved(&tenant, first).await;
        settle(&app).await;
        app.clock().advance(Duration::from_mins(11));
        let (inside, handle) = (app.clone(), tokio::runtime::Handle::current());
        *busy.during.lock().unwrap() = Some(Box::new(move || {
            let open = async {
                let tenant = inside.default_tenant();
                let late = shelf.put(&tenant, root(&inside), "Vape");
                saved(&tenant, late).await;
                deliver(&inside).await;
            };
            tokio::task::block_in_place(|| handle.block_on(open));
        }));
        settle(&app).await;
        assert_eq!(super::flow::rows(&app).await, 2);
        assert_eq!(busy.fake.sent().len(), 1);
        for _ in 0..3 {
            app.clock().advance(Duration::from_hours(25));
            settle(&app).await;
            assert_eq!(busy.fake.sent().len(), 2);
        }
    })
    .await
    .unwrap();
}

/// Tin đã hẹn mà job của nó mất trong lúc module bị tắt trên máy chủ: bật lại thì mục chưa báo vẫn được báo, đúng một lần.
#[tokio::test]
async fn bat_lai_thi_hen_lai_tin_chua_gui() {
    TestDatabase::run(async |test| {
        let shelf = Arc::new(Shelf::default());
        let (on, off_shelf) = (builder(test, &shelf).build().await.unwrap(), shelf.clone());
        let tenant = on.default_tenant();
        let id = shelf.put(&tenant, root(&on), "Pod");
        saved(&tenant, id).await;
        settle(&on).await;
        // Mục còn đó, lần hẹn thì không.
        let write = tenant.db().begin_write().await.unwrap();
        let state = crate::rescan::lock_state(&write, &tenant).await.unwrap();
        let update = write.update::<State>().filter(State::ID.eq(state.id));
        update.set(State::NOTICE_AT, None).exec().await.unwrap();
        write.commit().await.unwrap();
        drop((on, tenant));

        let off = TestApp::builder(test).module(Shop(off_shelf));
        let off = off.module_turned_off(crate::module()).build().await.unwrap();
        saved(&off.default_tenant(), id).await;
        settle(&off).await;
        drop(off);

        let told = Arc::new(FakeNotifier::new());
        let on = builder(test, &shelf).provide::<dyn Notifier>(told.clone()).build().await.unwrap();
        on.clock().set(Timestamp::now());
        settle(&on).await;
        on.clock().advance(Duration::from_mins(11));
        settle(&on).await;
        assert_eq!(told.sent().len(), 1);
        on.clock().advance(Duration::from_hours(30));
        settle(&on).await;
        assert_eq!(told.sent().len(), 1);
    })
    .await
    .unwrap();
}

/// Server không có `notifications`: job vẫn chạy, không lỗi, không ai được báo.
#[tokio::test]
async fn khong_co_module_thong_bao_van_chay() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        app.clock().set(Timestamp::now());
        let id = shelf.put(&tenant, root(&app), "Pod");
        saved(&tenant, id).await;
        settle(&app).await;
        app.clock().advance(Duration::from_hours(1));
        settle(&app).await;
        let state = tenant.db().read_latest().find::<crate::entity::State>().one().await.unwrap();
        assert_eq!(state.unwrap().notified_at, None);
    })
    .await
    .unwrap();
}
