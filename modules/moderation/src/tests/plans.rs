//! Thứ không đọc được: loại có chủ hay có dữ liệu cá nhân (không bao giờ quét), và module mà gói của khách tạm không có.

use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::content::Contents;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};

use super::ai_scan::{Robot, settings};
use super::*;
use crate::service::ModerationService;

/// Gói của mọi khách: có mọi module, hay thiếu `shop`.
#[derive(Default)]
struct Plans {
    without_shop: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl Entitlements for Plans {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        if !self.without_shop.load(Ordering::SeqCst) {
            return Ok(Arc::new(TenantEntitlements::unrestricted()));
        }
        let modules = ["moderation".to_owned()].into();
        let access = TenantAccess::Full;
        let limited =
            TenantEntitlements::limited(access, modules, Default::default(), Default::default());
        Ok(Arc::new(limited))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn loai_co_chu_hay_co_du_lieu_ca_nhan_khong_bao_gio_quet() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let contents: Contents = app.modules().contents();
        for key in ["shop.item", "shop.wish", "shop.buyer"] {
            assert!(contents.kind(key).is_some(), "{key}: module `shop` có khai");
        }
        let service = app.api::<ModerationService>().unwrap();
        let of_shop = |key: &&str| key.starts_with("shop.");
        let kinds: Vec<&str> =
            service.registry.kinds().map(|known| known.kind.key()).filter(of_shop).collect();
        assert_eq!(kinds, ["shop.item"]);
        for key in ["shop.wish", "shop.buyer"] {
            assert!(service.registry.kind(key).is_none(), "{key}");
        }
    })
    .await
    .unwrap();
}

/// Một khách `acme` có gói `plans`, `ada` đủ quyền.
async fn acme(
    test: &TestDatabase,
    plans: &Arc<Plans>,
    shelf: &Arc<Shelf>,
    robot: &Arc<Robot>,
) -> TestApp {
    let names = ALL.iter().map(|name| (*name).to_owned());
    TestApp::builder(test)
        .tenant("acme")
        .principal_in("acme", "ada", Principal::new(Uuid::from_u128(0xada), names))
        .provide::<dyn Entitlements>(plans.clone())
        .module(Shop(shelf.clone()))
        .module(crate::module_with(robot.clone()))
        .build()
        .await
        .unwrap()
}

/// Module không có trong gói: mọi dòng AI đến lượt của loại đó hoãn một lần, không nhận rồi trả từng dòng; dòng chưa đến lượt giữ giờ của nó.
#[tokio::test]
async fn goi_khong_co_module_thi_hoan_ca_loai_mot_lan() {
    use crate::entity::AiCheck;
    use autoxide_kernel::db::Queries as _;
    TestDatabase::run(async |test| {
        let (shelf, robot) = (Arc::new(Shelf::default()), Arc::new(Robot::default()));
        let plans = Arc::new(Plans::default());
        let app = acme(test, &plans, &shelf, &robot).await;
        app.clock().set(Timestamp::now());
        let acme = app.tenant("acme").await.unwrap();
        let org = autoxide_kernel::tenancy::root_of(acme.id()).as_uuid();
        for n in 0..5 {
            shelf.put(&acme, org, &format!("Ấm {n}"));
        }
        ok(&app, "ada", "PUT", "/ai", Some(settings(json!({})))).await;
        settle(&app).await;
        let rows = async || {
            let read = acme.db().read_latest();
            read.find::<AiCheck>().order_asc(AiCheck::ID).all().await.unwrap()
        };
        let before = rows().await;
        assert_eq!(before.len(), 5);
        let later = Timestamp::now() + Duration::from_hours(2);
        let write = acme.db().begin_write().await.unwrap();
        let update = write.update::<AiCheck>().filter(AiCheck::ID.eq(before[0].id));
        update.set(AiCheck::DUE_AT, Some(later)).exec().await.unwrap();
        write.commit().await.unwrap();

        plans.without_shop.store(true, Ordering::SeqCst);
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;
        let after = rows().await;
        assert!(robot.take().is_empty());
        assert!(after[0].due_at.unwrap() < Timestamp::now() + Duration::from_hours(3));
        let tomorrow = Timestamp::now() + Duration::from_hours(23);
        assert!(after[1..].iter().all(|row| row.due_at.unwrap() > tomorrow));
        // Nhận một dòng thì `stamp` của nó đổi: chỉ đúng một dòng được nhận.
        let taken = before.iter().zip(&after).filter(|(old, new)| old.stamp != new.stamp);
        assert_eq!(taken.count(), 1);
    })
    .await
    .unwrap();
}

/// Gói bỏ module `shop` rồi có lại: trong lúc đó không gì hỏng, không mục nào hiện, không mục nào mất; có lại thì như cũ, AI xem nốt việc còn chờ.
#[tokio::test]
async fn goi_tam_khong_co_module_thi_giu_nguyen_muc() {
    TestDatabase::run(async |test| {
        let (shelf, robot) = (Arc::new(Shelf::default()), Arc::new(Robot::default()));
        let plans = Arc::new(Plans::default());
        let app = acme(test, &plans, &shelf, &robot).await;
        app.clock().set(Timestamp::now());
        let acme = app.tenant("acme").await.unwrap();
        let org = autoxide_kernel::tenancy::root_of(acme.id()).as_uuid();
        ok(&app, "ada", "PUT", "/ai", Some(settings(json!({})))).await;
        let pod = shelf.put(&acme, org, "Pod");
        saved(&acme, pod).await;
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Pod"]);

        // Còn một việc chờ AI, một event chờ giao, và một lượt quét lại, đúng lúc gói bỏ module.
        let bad = shelf.put(&acme, org, "Món XẤU");
        saved(&acme, bad).await;
        plans.without_shop.store(true, Ordering::SeqCst);
        ok(&app, "ada", "POST", "/rescans", None).await;
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, Vec::<String>::new());
        assert!(robot.take().is_empty(), "không gửi gì của module mà khách không có");
        let runs = ok(&app, "ada", "GET", "/rescans", None).await;
        assert_eq!(runs["data"][0]["status"], "done", "{runs}");

        plans.without_shop.store(false, Ordering::SeqCst);
        assert_eq!(titles(&app, "ada", "").await, ["Pod"], "mục không bị đóng trong lúc đó");
        // Event đã lỡ của "Món XẤU": lượt mỗi ngày tìm ra nó, không ai phải bấm.
        assert_eq!(daily(&app, &acme).await, "daily");
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;
        let mut now = titles(&app, "ada", "").await;
        now.sort();
        assert_eq!(now, ["Món XẤU", "Pod"]);
    })
    .await
    .unwrap();
}

/// Chạy lượt mỗi ngày của khách `tenant` như lịch của core; trả lý do của lượt vừa lập.
async fn daily(app: &TestApp, tenant: &autoxide_kernel::tenancy::TenantContext) -> String {
    let service = app.api::<ModerationService>().unwrap();
    let transaction = tenant.db().begin_write().await.unwrap();
    let run = crate::rescan::start(&service, &transaction, tenant, crate::rescan::Reason::Daily);
    let run = run.await.unwrap();
    transaction.commit().await.unwrap();
    settle(app).await;
    run.reason
}
