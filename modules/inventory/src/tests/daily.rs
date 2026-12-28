//! Lượt kiểm đầu ngày và thông báo: lô hết hạn đổi mức tồn, mỗi lô báo tối đa hai lần, sắp hết hàng gộp theo giờ, đúng số của từng nút.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::Notifier;
use autoxide_notifications::api::testing::FakeNotifier;

use super::*;

async fn world(test: &TestDatabase) -> (TestApp, Tree, Arc<FakeNotifier>) {
    let notifier = Arc::new(FakeNotifier::new());
    let app = builder(test).provide::<dyn Notifier>(notifier.clone()).build().await.unwrap();
    let tree = Tree::planned().plant(&app.default_tenant()).await;
    (app, tree, notifier)
}

fn at(raw: &str) -> Timestamp {
    Timestamp::parse_rfc3339(raw).unwrap()
}

/// Qua lượt đầu ngày bắt đầu lúc `start` (00:10 giờ Việt Nam): core rải việc của các khách trong 30 phút sau đó.
pub(super) async fn new_day(app: &TestApp, start: Timestamp) {
    app.clock().set(start);
    drain(app).await;
    app.clock().set(start + Duration::from_mins(45));
    drain(app).await;
}

/// Tham số của tin thứ `index` với người với tới đúng các nút `units`.
fn told(notifier: &FakeNotifier, index: usize, units: &[OrgId]) -> Option<Value> {
    let sent = notifier.sent();
    let units: Vec<Uuid> = units.iter().map(|unit| unit.as_uuid()).collect();
    FakeNotifier::content_for(&sent[index], &units).map(|(params, _)| params)
}

#[tokio::test]
async fn sap_het_hang_gop_theo_gio() {
    TestDatabase::run(async |test| {
        let (app, tree, notifier) = world(test).await;
        app.clock().set(at("2027-06-01T03:05:00Z"));
        let kinds = notifier.kinds();
        let own: Vec<_> = kinds.iter().filter(|kind| kind.starts_with("inventory.")).collect();
        assert_eq!(
            own,
            [
                "inventory.stock_low",
                "inventory.lots_expiring",
                "inventory.transfer_discrepancy",
                "inventory.purchases_late",
            ]
        );
        let a = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let b = warehouse(&app, "B", json!({"org_id": tree.b.as_uuid()})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        for (house, variant) in [(&a, &pan), (&a, &lid), (&b, &pan)] {
            post(&app, receipt(house, variant, 10)).await;
            ok(
                &app,
                "ada",
                "PUT",
                &format!("/warehouses/{house}/stock/{variant}/settings"),
                Some(json!({"low_threshold": 3})),
            )
            .await;
        }
        drain(&app).await;
        app.clock().set(at("2027-06-01T04:10:00Z"));
        drain(&app).await;
        // Lập dòng tồn rồi nhập ngay thì không phải là hết hàng.
        assert_eq!(notifier.sent().len(), 0, "{:?}", notifier.sent());

        // A: chảo sắp hết, vung hết. B: chảo xuống thấp rồi nhập lại trước lúc báo.
        post(&app, adjustment(&a, &pan, -8)).await;
        post(&app, adjustment(&a, &lid, -10)).await;
        post(&app, adjustment(&b, &pan, -9)).await;
        post(&app, receipt(&b, &pan, 9)).await;
        deliver(&app).await;
        app.clock().set(at("2027-06-01T04:59:00Z"));
        drain(&app).await;
        assert_eq!(notifier.sent().len(), 0);
        app.clock().set(at("2027-06-01T05:03:00Z"));
        drain(&app).await;
        assert_eq!(notifier.sent().len(), 1);
        assert_eq!(told(&notifier, 0, &[tree.a, tree.b]), Some(json!({"low": 1, "out": 1})));
        assert_eq!(told(&notifier, 0, &[tree.b]), None);
        // Giờ sau không có gì mới: không nhắc lại.
        app.clock().set(at("2027-06-01T07:03:00Z"));
        drain(&app).await;
        assert_eq!(notifier.calls().len(), 1);
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lo_het_han_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, tree, notifier) = world(test).await;
        // Sau ngày chạy test: lịch của core bỏ qua khách lập sau lúc lượt bắt đầu.
        app.clock().set(at("2027-06-01T03:00:00Z"));
        let a = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_receipt(&a, &milk, 5, "GAN", "2027-07-10")).await;
        post(&app, lot_receipt(&a, &milk, 5, "XA", "2028-01-01")).await;
        drain(&app).await;
        let mut days = Vec::new();
        for day in 1..=45 {
            new_day(&app, at("2027-06-01T17:10:00Z") + Duration::from_hours(24 * day)).await;
            days.push(notifier.sent().len());
        }
        // Vào khoảng 30 ngày: 10/06 (lượt chạy đầu ngày 10 giờ Việt Nam). Hết hạn: từ 11/07. Mỗi việc một tin, không nhắc lại.
        assert_eq!(notifier.sent().len(), 2, "{days:?}");
        assert_eq!(told(&notifier, 0, &[tree.a]), Some(json!({"soon": 1, "expired": 0})));
        assert_eq!(told(&notifier, 1, &[tree.a]), Some(json!({"soon": 0, "expired": 1})));
        assert_eq!((days[6], days[7]), (0, 1), "{days:?}");
        assert_eq!((days[37], days[38]), (1, 2), "{days:?}");

        // Lô cuối hết hạn: mức tồn tự đổi, có event, dù không ai chạm vào kho.
        ok(
            &app,
            "ada",
            "PUT",
            &format!("/warehouses/{a}/stock/{milk}/settings"),
            Some(json!({"low_threshold": 1})),
        )
        .await;
        assert_eq!(stock(&app, &a, &milk).await["level"], "in_stock");
        new_day(&app, at("2028-01-01T17:10:00Z")).await;
        assert_eq!(stock(&app, &a, &milk).await["level"], "out_of_stock");
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Không có module `notifications`: mọi thứ khác vẫn chạy, không job thừa nào nằm lại.
#[tokio::test]
async fn khong_co_ai_gui_tin() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 1)).await;
        post(&app, adjustment(&house, &pan, -1)).await;
        drain(&app).await;
        app.clock().set(Timestamp::now() + Duration::from_hours(48));
        drain(&app).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Event: mỗi lần đổi một `stock_changed` kèm số thứ tự; hết, có lại, sắp hết đúng lúc đổi mức.
#[tokio::test]
async fn event_doi_muc() {
    use autoxide_kernel::error::Error;
    use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
    use autoxide_kernel::module::{Manifest, Module, StartContext};
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct Ear(Arc<Mutex<Vec<(String, i64, i64)>>>);

    #[autoxide_kernel::async_trait]
    impl EventHandler for Ear {
        async fn handle(&self, event: &Delivered) -> Result<(), Error> {
            let number = |name: &str| event.payload[name].as_i64().unwrap();
            let name = event.name.trim_start_matches("inventory.").to_owned();
            self.0.lock().unwrap().push((name, number("sequence"), number("available")));
            Ok(())
        }
    }

    impl Module for Ear {
        fn manifest(&self) -> Manifest {
            Manifest::new("ear", "Listens.")
        }

        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            for event in ["stock_changed", "stock_low", "stock_out", "stock_back"] {
                let name: &'static str = Box::leak(format!("inventory.{event}").into_boxed_str());
                context.subscribe(Subscription::new(name, Arc::new(self.clone())))?;
            }
            Ok(())
        }
    }

    TestDatabase::run(async |test| {
        let ear = Ear::default();
        let app = builder(test).module(ear.clone()).build().await.unwrap();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 5)).await;
        ok(
            &app,
            "ada",
            "PUT",
            &format!("/warehouses/{house}/stock/{pan}/settings"),
            Some(json!({"low_threshold": 2})),
        )
        .await;
        hold(&app, "orders:1", &[of(&pan, 3)]).await;
        hold(&app, "orders:2", &[of(&pan, 2)]).await;
        orders(&app)
            .commit(&app.default_tenant(), Actor::system(), named("orders:1"))
            .await
            .unwrap();
        orders(&app)
            .release(&app.default_tenant(), Actor::system(), named("orders:2"))
            .await
            .unwrap();
        post(&app, receipt(&house, &pan, 5)).await;
        deliver(&app).await;
        let mut heard = ear.0.lock().unwrap().clone();
        heard.sort_by_key(|(name, sequence, _)| (*sequence, name.clone()));
        let heard: Vec<String> = heard
            .iter()
            .map(|(name, sequence, left)| format!("{sequence} {name} {left}"))
            .collect();
        assert_eq!(
            heard,
            [
                "1 stock_back 5",
                "1 stock_changed 5",
                "2 stock_changed 2",
                "2 stock_low 2",
                "3 stock_changed 0",
                "3 stock_out 0",
                "4 stock_changed 0",
                "5 stock_back 2",
                "5 stock_changed 2",
                "6 stock_changed 7",
            ]
        );
    })
    .await
    .unwrap();
}
