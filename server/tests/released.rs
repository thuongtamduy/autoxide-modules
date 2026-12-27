//! Bỏ app thì mọi module phải được giải phóng. Hai thứ giữ nhau bằng `Arc` thì cả hai, kèm mọi kết nối database, ở lại tới hết chương trình: bộ test của một module từng tốn 8 GB vì một vòng như vậy.

// Cả file dưới `tests/` là mã test: hỏng thì dừng ngay và nói rõ chỗ, như `cli.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::any::type_name;
use std::sync::{Arc, Weak};

use autoxide_address::api::AdministrativeUnits;
use autoxide_address::api::testing::FakeAdministrativeUnits;
use autoxide_kernel::access::AccountVerification;
use autoxide_kernel::mail::Mailer;
use autoxide_testkit::{FakeAccountVerification, FakeMailer, TestApp, TestDatabase};

/// Tay cầm yếu tới phần một module công bố: tên của nó, và nó còn sống không.
type Watched = (&'static str, Box<dyn Fn() -> bool>);

fn watch<T: ?Sized + Send + Sync + 'static>(app: &TestApp) -> Watched {
    let weak: Weak<T> = Arc::downgrade(&app.api::<T>().unwrap());
    (type_name::<T>(), Box::new(move || weak.upgrade().is_some()))
}

#[tokio::test]
async fn bo_app_thi_khong_module_nao_con_song() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com")
            // Chỉ dùng trong test.
            .setting("AUTOXIDE_SECRET_KEY", "khoa-chi-dung-trong-test-0123456789-abcdef")
            .provide::<dyn Mailer>(Arc::new(FakeMailer::new()))
            .provide::<dyn AccountVerification>(Arc::new(FakeAccountVerification::default()))
            .user("ada", 0xada, &["content.read"])
            .module(autoxide_files::module())
            .module(content::module())
            .module(menus::module())
            .module(engage::module())
            .module(catalog::module())
            .provide::<dyn AdministrativeUnits>(Arc::new(FakeAdministrativeUnits::new()))
            .module(customers::module())
            .module(inventory::module())
            .module(orders::module())
            .module(promotions::module())
            .module(shipping::module())
            .module(moderation::module())
            .build()
            .await
            .unwrap();
        // Có request, job, event chạy qua, như trong một test thường.
        app.get("/api/v1/content/entries").token("ada").send().await.unwrap();
        while app.run_jobs().await.unwrap() + app.deliver_events().await.unwrap() > 0 {}
        let watched = [
            watch::<dyn autoxide_files::api::Files>(&app),
            watch::<dyn content::api::Content>(&app),
            watch::<dyn catalog::api::Catalog>(&app),
            watch::<dyn customers::api::Customers>(&app),
            watch::<dyn inventory::api::Inventory>(&app),
            watch::<dyn orders::api::Orders>(&app),
            watch::<dyn orders::api::Discounts>(&app),
            watch::<dyn orders::api::ShippingRates>(&app),
            watch::<dyn promotions::api::Promotions>(&app),
            watch::<dyn shipping::api::Shipping>(&app),
        ];
        assert!(watched.iter().all(|(_, alive)| alive()));
        drop(app);
        let left: Vec<&str> =
            watched.iter().filter(|(_, alive)| alive()).map(|(name, _)| *name).collect();
        assert_eq!(left, Vec::<&str>::new(), "còn ai đó giữ các phần này");
    })
    .await
    .unwrap();
}
