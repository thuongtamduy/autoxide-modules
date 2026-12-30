//! Module bị tắt trên máy chủ rồi bật lại: event của quãng đó không tới nữa, `missed_events` phải làm đủ những việc mà các bên nghe đã lỡ.

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::Duration;

use super::fill::put_setting;
use super::*;
use crate::price_plans::tests::{at as hour, variant};
use crate::price_spans::tests::every_write::exact;
use crate::restrictions::tests::{complaint, restrict};
use crate::tests::{ok, on_sale, simple};

/// Module rỗng mang tên `auth`: có module đang TẮT thì kernel kiểm đủ phụ thuộc.
struct Auth;

impl Module for Auth {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "Stand-in for a module of the core.")
    }

    fn start(&mut self, _: &mut StartContext<'_>) -> Result<(), Error> {
        Ok(())
    }
}

/// Khách mặc định, cây gốc → A → A1, gốc → B; `on`: module có chạy không. Dựng lại trên cùng database như máy chủ khởi động lại.
async fn server(test: &TestDatabase, on: bool) -> TestApp {
    let mut ada = ALL.to_vec();
    ada.push("kernel.settings.manage");
    let app = TestApp::builder(test)
        .user("ada", crate::tests::ADA, &ada)
        .module(Auth)
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none");
    let app = if on { app.module(crate::module()) } else { app.module_turned_off(crate::module()) };
    app.build().await.unwrap()
}

/// Trong lúc tắt: cửa hàng A1 dời từ A sang B, và một giá đã hẹn tới giờ.
#[tokio::test]
async fn tat_roi_bat_lai_thi_duoi_kip() {
    TestDatabase::run(async |test| {
        test.clock().set(hour(8, 0));
        let on = server(test, true).await;
        let tree = Tree::planned(OrgId::from_uuid(Uuid::nil())).plant(&on, None).await;
        tree.websites(&on, "ada").await;
        let shared = on_sale(&on, "ada", simple("Áo chung", "CHUNG")).await;
        let own = on_sale(&on, "ada", at(simple("Áo của A1", "A1"), tree.a1)).await;
        let banned = on_sale(&on, "ada", simple("Bị ẩn", "AN")).await;
        restrict(&on, &format!("/products/{}", id(&banned)), complaint()).await;
        // A1 theo giá của A, sau khi dời thì không. B cấm một thứ mà A không cấm.
        let price = async |amount: i64, more: Value| {
            let item = json!({"variant_id": variant(&shared), "amount_minor": amount});
            let mut body = json!({"items": [item]});
            for (key, value) in more.as_object().unwrap() {
                body[key] = value.clone();
            }
            ok(&on, "POST", "/price-changes", Some(body)).await;
        };
        price(80_000, json!({"org_id": tree.a.as_uuid()})).await;
        price(91_000, json!({"starts_at": hour(9, 0)})).await;
        let ban = json!({"kind": "ban", "reason": "cam", "org_id": tree.b.as_uuid()});
        ok(&on, "POST", "/rules", Some(ban)).await;
        settle(&on).await;
        on.clock().advance(Duration::from_mins(5));
        settle(&on).await;
        let own = format!("/products/{}", id(&own));
        assert_eq!(ok(&on, "GET", &own, None).await["status"], "active", "đối chứng");
        drop(on);

        let off = server(test, false).await;
        let tenant = off.default_tenant();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        // Core chỉ xếp job làm bù cho khách có event bị lỡ.
        put_setting(&off, "content.site_url", "https://example.com").await;
        off.clock().set(hour(9, 5));
        settle(&off).await;
        drop((off, tenant));

        let on = server(test, true).await;
        let hidden = async || {
            let answer = on.get("/api/v1/catalog/public/products/bi-an?locale=vi").send().await;
            answer.unwrap().status_code().as_u16()
        };
        assert_eq!(hidden().await, 451, "vừa bật, chưa job nào chạy");
        for _ in 0..3 {
            settle(&on).await;
            on.clock().advance(Duration::from_mins(5));
        }
        exact(&on.default_tenant(), "sau khi làm bù").await;
        assert_eq!(
            ok(&on, "GET", &own, None).await["status"],
            "inactive",
            "nay theo lệnh cấm của B"
        );
        let uri = format!("/price-history?limit=100&product_id={}", id(&shared));
        let lines = ok(&on, "GET", &uri, None).await;
        let booked = lines.as_array().unwrap().iter().filter(|one| one["amount_minor"] == 91_000);
        assert_eq!(booked.count(), 1, "{lines}");
        assert_eq!(hidden().await, 451);
    })
    .await
    .unwrap();
}

/// Xếp job làm bù như core làm khi module bật lại.
#[derive(serde::Serialize)]
struct Again {}

impl Job for Again {
    const KIND: &'static str = crate::missed_events::CATCH_UP;
}

/// Core không nói đã lỡ event nào, nên job chạy cả khi không lỡ gì: nó không đổi dòng nào, chạy hai lần cũng vậy. Nhất là không động tới lệnh ẩn:
/// mọi loại nơi áp dụng đều có ở đây.
#[tokio::test]
async fn khong_lo_gi_thi_khong_doi_gi() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        let mut shelves = Vec::new();
        for (name, unit) in [("Một", tree.root), ("Hai", tree.a), ("Ba", tree.a1)] {
            let shelf = category_at(&app, "ada", name, tree.root.as_uuid(), None).await;
            restrict(&app, &format!("/categories/{shelf}"), at(complaint(), unit)).await;
            shelves.push(shelf);
        }
        for (name, sku, unit) in [("Hàng A", "HA", tree.a), ("Hàng B", "HB", tree.b)] {
            let mut body = at(simple(name, sku), unit);
            body["category_ids"] = json!(shelves);
            let made = on_sale(&app, "ada", body).await;
            restrict(&app, &format!("/products/{}", id(&made)), complaint()).await;
        }
        settle(&app).await;
        let tenant = app.tenant("acme").await.unwrap();
        let before = dump(&tenant, &[]).await;
        for _ in 0..2 {
            let write = tenant.db().begin_write().await.unwrap();
            let queue = JobQueue::new("catalog");
            queue.enqueue(&write, &tenant, &Again {}, EnqueueOptions::default()).await.unwrap();
            write.commit().await.unwrap();
            settle(&app).await;
        }
        assert_eq!(differences(&before, &dump(&tenant, &[]).await), Vec::<String>::new());
    })
    .await
    .unwrap();
}
