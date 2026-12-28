//! Khách mà gói CHƯA có `catalog` lúc tách / gộp: event `kernel.relocation_finished` tới lúc đó thì core bỏ. Thêm `catalog` vào gói rồi thì
//! `relocation::CatchUp` phải làm đủ những việc mà các bên nghe event đó đã lỡ.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantId};
use autoxide_kernel::time::Duration;
use autoxide_testkit::FakePlans;

use super::*;
use crate::price_spans::tests::every_write::exact;
use crate::restrictions::entity::Restriction;
use crate::restrictions::tests::{complaint, restrict};
use crate::rules::tests::morning;
use crate::tests::{ok, on_sale, send, simple};

/// Khách `acme`, cây gốc → A → A1, gốc → B; gói đặt được cho từng khách.
async fn planned(test: &TestDatabase, plans: &FakePlans) -> (TestApp, Tree) {
    test.clock().set(morning(1, 2));
    let app = TestApp::builder(test)
        .plans(plans)
        .tenant("acme")
        .placement("spare")
        .principal_in("acme", "ada", boss())
        .publish_users()
        .module(autoxide_files::module())
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", CACHE_SECONDS)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant("acme").await.unwrap();
    let tree = Tree::planned(root_of(tenant.id())).plant(&app, Some("acme")).await;
    (app, tree)
}

/// Tách `unit` thành khách `acme-a`, gói chỉ có `modules`, rồi giao hết event. Khách mới mang ID của nút nên đặt gói trước được.
async fn split_without_catalog(app: &TestApp, plans: &FakePlans, unit: OrgId) -> TenantContext {
    plans.set_modules(TenantId::from_uuid(unit.as_uuid()), &["content", "files"]);
    let north = app.split_tenant("acme", unit, "acme-a", "spare").await.unwrap();
    app.users().set("north", boss().in_tenant(north.id()));
    settle(app).await;
    north
}

fn with_catalog(plans: &FakePlans, tenant: &TenantContext) {
    plans.set_modules(tenant.id(), &["content", "files", "catalog"]);
}

/// Lịch của core gọi `StartDay` mỗi giờ; job chờ module bật lại chạy trong vòng một giờ.
async fn hours(app: &TestApp, slug: &str, count: usize) {
    let tenant = app.tenant(slug).await.unwrap();
    for _ in 0..count {
        app.clock().advance(Duration::from_hours(1));
        crate::readiness::job::plan(&JobQueue::new("catalog"), &tenant).await.unwrap();
        settle(app).await;
    }
}

/// Lệnh ẩn vì pháp lý mà nhánh đặt trên một danh mục dùng chung: ở khách mới nó phải ẩn NGAY khi module bật, không đợi job làm bù; job rồi mới
/// sửa sổ cho đúng nơi áp dụng.
#[tokio::test]
async fn thu_dang_an_khong_hien_lai() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let (app, tree) = planned(test, &plans).await;
        let shared = category_at(&app, "ada", "Kệ chung", tree.root.as_uuid(), None).await;
        let mut body = at(simple("Hàng A", "HA"), tree.a);
        body["category_ids"] = json!([shared]);
        on_sale(&app, "ada", body).await;
        let order = at(complaint(), tree.a);
        restrict(&app, &format!("/categories/{shared}"), order).await;
        settle(&app).await;
        let north = split_without_catalog(&app, &plans, tree.a).await;
        with_catalog(&plans, &north);
        let shown = async || page(&app, "acme-a", "/categories/ke-chung?locale=vi").await.0;
        assert_eq!(shown().await, 451, "module vừa bật, job chưa chạy");
        hours(&app, "acme-a", 2).await;
        assert_eq!(shown().await, 451);
        let read = north.db().read_latest();
        let rows = read.find::<Restriction>().all().await.unwrap();
        let rows: Vec<_> = rows.iter().map(|one| (one.org_id, one.whole)).collect();
        assert_eq!(rows, [(tree.a.as_uuid(), true)], "lệnh nay áp dụng cho cả khách mới");
        // Người của khách mới gỡ được lệnh như mọi lệnh.
        let list = ok_as(&app, "north", "GET", "/restrictions", None).await;
        let lift = format!("/restrictions/{}/lift", id(&list[0]));
        ok_as(&app, "north", "POST", &lift, Some(json!({"lift_reason": "Bị bác"}))).await;
        assert_eq!(shown().await, 200);
    })
    .await
    .unwrap();
}

/// Giá đã hẹn được ghi sổ, danh mục chép sang có bản đã đăng, danh mục mà cha ở lại khách cũ lên cấp một.
#[tokio::test]
async fn gia_hen_ban_da_dang_va_danh_muc_mo_coi() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let (app, tree) = planned(test, &plans).await;
        let shared = category_at(&app, "ada", "Chung", tree.root.as_uuid(), None).await;
        let above = category_at(&app, "ada", "Cha", tree.a.as_uuid(), None).await;
        let below = category_at(&app, "ada", "Con", tree.a1.as_uuid(), Some(&above)).await;
        let mut body = at(simple("Hàng A", "HA"), tree.a1);
        body["category_ids"] = json!([shared]);
        let made = on_sale(&app, "ada", body).await;
        let starts = app.clock().now() + Duration::from_hours(10);
        let item = json!({"variant_id": made["variants"][0]["id"], "amount_minor": 91_000});
        ok(&app, "POST", "/price-changes", Some(json!({"items": [item], "starts_at": starts})))
            .await;
        // A1 dời khỏi A: danh mục "Con" của nó nay nằm dưới danh mục của một nhánh khác.
        let tenant = app.tenant("acme").await.unwrap();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.root, 8).await.unwrap();
        write.commit().await.unwrap();
        settle(&app).await;

        let north = split_without_catalog(&app, &plans, tree.a1).await;
        with_catalog(&plans, &north);
        hours(&app, "acme-a", 12).await;

        let uri = format!("/price-history?limit=100&product_id={}", id(&made));
        let lines = ok_as(&app, "north", "GET", &uri, None).await;
        let booked = lines.as_array().unwrap().iter().any(|one| one["amount_minor"] == 91_000);
        assert!(booked, "sổ giá thiếu lần đổi đã hẹn: {lines}");
        exact(&north, "sau khi làm bù").await;
        let now = app.clock().now().to_json_string();
        let uri = format!("/categories/{shared}/shown-at?at={now}");
        let found = ok_as(&app, "north", "GET", &uri, None).await;
        assert_ne!(found["shown"], Value::Null, "{found}");
        let roots = ok_as(&app, "north", "GET", "/categories?root=true", None).await;
        assert!(roots.to_string().contains(&below), "{roots}");
    })
    .await
    .unwrap();
}

/// Gộp vào một khách mà gói đang thiếu `catalog`: hàng vừa về, đang bán, phải theo quy tắc ở nút trên khi module bật lại.
#[tokio::test]
async fn gop_luc_khach_nhan_tat_module() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let (app, tree) = planned(test, &plans).await;
        let made = on_sale(&app, "ada", at(simple("Hàng A", "HA"), tree.a)).await;
        settle(&app).await;
        app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        settle(&app).await;
        ok(&app, "POST", "/rules", Some(json!({"kind": "ban", "reason": "cam"}))).await;
        hours(&app, "acme", 1).await;
        let acme = app.tenant("acme").await.unwrap();
        plans.set_modules(acme.id(), &["content", "files"]);
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        settle(&app).await;
        with_catalog(&plans, &acme);
        // Vẫn trong ngày: lượt kiểm đầu ngày của khách nhận đã chạy từ trước khi gộp.
        hours(&app, "acme", 2).await;
        let uri = format!("/products/{}", id(&made));
        assert_eq!(ok(&app, "GET", &uri, None).await["status"], "inactive");
    })
    .await
    .unwrap();
}

/// Xếp job làm bù như core làm khi module bật lại.
#[derive(serde::Serialize)]
struct Again {}

impl Job for Again {
    const KIND: &'static str = crate::relocation::CATCH_UP;
}

/// Core không nói đã lỡ event nào, nên job chạy cả khi không lỡ gì: sau một lượt tách, một lượt gộp đã nghe đủ event thì nó không đổi dòng nào,
/// chạy hai lần cũng vậy. Nhất là không động tới lệnh ẩn: mọi loại nơi áp dụng đều có ở đây.
#[tokio::test]
async fn khong_lo_gi_thi_khong_doi_gi() {
    TestDatabase::run(async |test| {
        let (app, tree) = planned(test, &FakePlans::default()).await;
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
        let again = async |slug: &str, step: &str| {
            let tenant = app.tenant(slug).await.unwrap();
            let before = dump(&tenant, &[]).await;
            for _ in 0..2 {
                let write = tenant.db().begin_write().await.unwrap();
                let queue = JobQueue::new("catalog");
                queue.enqueue(&write, &tenant, &Again {}, EnqueueOptions::default()).await.unwrap();
                write.commit().await.unwrap();
                settle(&app).await;
            }
            assert_eq!(
                differences(&before, &dump(&tenant, &[]).await),
                Vec::<String>::new(),
                "{step}"
            );
        };
        again("acme", "chưa tách bao giờ").await;
        app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        settle(&app).await;
        again("acme-a", "khách mới").await;
        again("acme", "khách cũ").await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        settle(&app).await;
        again("acme", "gộp lại").await;
        let (status, _) = send(&app, "ada", "GET", "/restrictions", "*", None).await;
        assert!(status.is_success());
    })
    .await
    .unwrap();
}
