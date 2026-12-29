//! Tách rồi gộp nhiều lượt, và việc còn dở lúc tách / gộp: yêu cầu xoá tới muộn, tin báo đang chờ, địa chỉ cũ trùng nhau. Chạy trên SQLite
//! và PostgreSQL.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::{OrgId, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::Notifier;
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{FakePlans, TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::authors::EntryAuthor;
use crate::authors_erased::ErasedAuthor;
use crate::moved_units::{OnMoved, UNIT_MOVED};
use crate::org_tests::{call, made};
use crate::people::People;
use crate::relocation_check::{AfterSplit, FINISHED};
use crate::relocation_tests::{World, boss, draft, term};
use crate::support_tests::{RelocationInput, RelocationKind, TenantRelocations};
use crate::terms_model::EntryTerm;

/// Hồ sơ bị xoá tay trước, rồi CHÍNH người đó đòi xoá: khách phải nhớ.
#[tokio::test]
async fn xoa_tay_roi_moi_doi_xoa_cung_vao_so() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let gone = world.author("boss", world.root, "khach-moi").await;
        world.post("boss", world.north, "bai", &[], &[&gone]).await;
        world.split().await;
        let (status, _) =
            call(&world.app, "DELETE", &format!("/authors/{gone}"), "boss", None).await;
        assert!(status.is_success());
        world.erase("acme", &gone).await;
        world.merge("acme-north", "acme", world.root).await.unwrap();
        let (status, back) =
            call(&world.app, "GET", &format!("/authors/{gone}"), "boss", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{back}");
    })
    .await
    .unwrap();
}

/// Tài khoản liên kết bị xoá ở khách cũ khi module tắt (đường `offline`), rồi gộp về.
#[tokio::test]
async fn tai_khoan_bi_xoa_thi_ho_so_khong_tro_lai() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let gone = world.author("boss", world.root, "khach-moi").await;
        let user = Uuid::from_u128(0x7e4b);
        let change = Some(json!({"user_id": user}));
        let (status, body) =
            call(&world.app, "PATCH", &format!("/authors/{gone}"), "boss", change).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        world.post("boss", world.north, "bai", &[], &[&gone]).await;
        world.split().await;
        let acme = world.tenant("acme").await;
        let deleted =
            Delivered::new(acme.clone(), "auth", USER_DELETED, json!({"before": {"id": user}}));
        People::offline().handle(&deleted).await.unwrap();
        assert_eq!(acme.db().read_latest().find::<ErasedAuthor>().count().await.unwrap(), 1);
        world.merge("acme-north", "acme", world.root).await.unwrap();
        let (status, back) =
            call(&world.app, "GET", &format!("/authors/{gone}"), "boss", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{back}");
        assert_eq!(acme.db().read_latest().find::<EntryAuthor>().count().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Nhiều vòng tách rồi gộp về, mỗi vòng sửa một chút.
#[tokio::test]
async fn nhieu_vong_tach_gop() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let root = world.root.as_uuid();
        let top = term(&world.app, "boss", root, "category", "tren", None).await;
        let news = term(&world.app, "boss", root, "category", "tin-0", Some(&top)).await;
        let author = world.author("boss", world.root, "chung").await;
        world.post("boss", world.shop, "bai", &[&news], &[&author]).await;
        world.post("boss", world.south, "nam", &[&news], &[&author]).await;
        for round in 1..=3_usize {
            let change = json!({"translations": [{"locale": "vi", "name": "Tin", "slug": format!("tin-{round}")}]});
            let (status, body) = call(&world.app, "PATCH", &format!("/terms/{news}"), "boss", Some(change)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let unit = [world.north, world.shop, world.south][round - 1];
            let who = format!("v{round}");
            let slug = format!("acme-{who}");
            let split = world.app.split_tenant("acme", unit, &slug, "spare").await;
            let moved = split.unwrap_or_else(|error| panic!("vòng {round}: {error}"));
            world.app.users().set(&who, boss().in_tenant(moved.id()));
            world.settle().await;
            for old in 0..round {
                let (_, body) = world.resolve(&who, &format!("/chuyen-muc/tin-{old}")).await;
                assert_eq!(body["data"]["redirect"]["location"], json!(format!("/chuyen-muc/tin-{round}")), "vòng {round}: {body}");
            }
            world.merge(&slug, "acme", if round == 2 { world.north } else { world.root }).await.unwrap_or_else(|error| panic!("gộp vòng {round}: {error}"));
            world.settle().await;
            let mut listed = world.listed("boss", &format!("tin-{round}")).await;
            listed.sort();
            assert_eq!(listed, ["bai", "nam"], "vòng {round}");
        }
    })
    .await
    .unwrap();
}

/// Khách tách ra lúc module tắt (dòng nối treo chưa ai dọn) rồi gộp vào khách thứ ba có module: không dòng treo.
#[tokio::test]
async fn tach_luc_module_tat_roi_gop_vao_khach_thu_ba() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let world = World::build(TestApp::builder(test).plans(&plans)).await;
        let top = term(&world.app, "boss", world.north.as_uuid(), "category", "bac", None).await;
        let own =
            term(&world.app, "boss", world.shop.as_uuid(), "category", "duoi", Some(&top)).await;
        world.post("boss", world.shop, "bai", &[&top, &own], &[]).await;
        world.move_unit(world.shop, world.south).await;
        plans.set_modules(TenantId::from_uuid(world.south.as_uuid()), &[]);
        world.split_off(world.south, "south", "spare").await;
        let other = world.tenant("other").await;
        world.merge("acme-south", "other", OrgId::from_uuid(other.id().as_uuid())).await.unwrap();
        world.settle().await;
        for _ in 0..3 {
            world.app.clock().advance(Duration::from_hours(1));
            world.settle().await;
        }
        let read = other.db().read_latest();
        let links = read.find::<EntryTerm>().all().await.unwrap().len();
        let row = world.get("other", &format!("/terms/{own}")).await;
        assert_eq!((links, &row["data"]["parent_id"]), (1, &Value::Null), "{row}");
    })
    .await
    .unwrap();
}

/// Hai chuyên mục khác nhau của hai khách từng dùng cùng một địa chỉ: chỉ dẫn được tới một nơi, của khách nhận, và kế hoạch nói trước.
#[tokio::test]
async fn dia_chi_cu_trung_nhau_thi_ke_hoach_noi() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        world.split().await;
        for (who, org, slug) in [("boss", world.south, "nam"), ("north", world.north, "bac")] {
            let one = term(&world.app, who, org.as_uuid(), "category", "khuyen-mai", None).await;
            world.post(who, org, slug, &[&one], &[]).await;
            let change = json!({"translations": [{"locale": "vi", "name": slug, "slug": format!("khuyen-mai-{slug}")}]});
            let (status, body) =
                call(&world.app, "PATCH", &format!("/terms/{one}"), who, Some(change)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let input = RelocationInput::new(RelocationKind::Merge, "acme-north", "x")
            .into(Some("acme".to_owned()))
            .under_org(Some(world.root.as_uuid()));
        let relocations = world.app.api::<TenantRelocations>().unwrap();
        let plan = relocations.plan(&input, Language::En).await.unwrap();
        let code = "content.merge_old_addresses_dropped";
        let said: Vec<_> = plan.warnings.iter().filter(|one| one.code == code).collect();
        assert_eq!(said.len(), 1, "{:?}", plan.warnings);
        assert!(said[0].message.starts_with("1 former address(es)"), "{}", said[0].message);
        world.merge("acme-north", "acme", world.root).await.unwrap();
        for slug in ["nam", "bac"] {
            assert_eq!(world.listed("boss", &format!("khuyen-mai-{slug}")).await, [slug]);
        }
        let (_, body) = world.resolve("boss", "/chuyen-muc/khuyen-mai").await;
        assert_eq!(body["data"]["redirect"]["location"], "/chuyen-muc/khuyen-mai-nam", "{body}");
    })
    .await
    .unwrap();
}

/// Lịch hỏng vì tài khoản bị xoá, tin báo còn chờ 10 phút thì nhánh được tách: phải còn người nhận.
#[tokio::test]
async fn lich_hong_roi_tach_ngay_thi_khach_moi_bao() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let mine = notifier.clone();
        let world = World::build(TestApp::builder(test).provide::<dyn Notifier>(mine)).await;
        let post = world.post("boss", world.north, "bac", &[], &[]).await;
        let run_at = json!(Timestamp::now() + Duration::from_hours(48));
        made(
            &world.app,
            &format!("/entries/{post}/schedules"),
            "temp",
            json!({"action": "unpublish", "run_at": run_at}),
        )
        .await;
        let acme = world.tenant("acme").await;
        let user = Uuid::from_u128(0x7e4b);
        let deleted =
            Delivered::new(acme.clone(), "auth", USER_DELETED, json!({"before": {"id": user}}));
        People::offline().handle(&deleted).await.unwrap();
        world.split().await;
        for _ in 0..4 {
            world.app.clock().advance(Duration::from_mins(20));
            world.settle().await;
        }
        let sent: Vec<String> = notifier.sent().iter().map(|one| one.kind.to_string()).collect();
        assert_eq!(sent, ["content.schedules_failed"]);
    })
    .await
    .unwrap();
}

/// Nút dời chỗ trong nhánh rồi nhánh được tách khi tin báo còn chờ: khách cũ không thấy bài nữa, khách mới báo.
#[tokio::test]
async fn doi_nut_trong_nhanh_roi_tach_ngay_thi_khach_moi_bao() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let mine = notifier.clone();
        let world = World::build(TestApp::builder(test).provide::<dyn Notifier>(mine)).await;
        let news = term(&world.app, "boss", world.north.as_uuid(), "category", "bac", None).await;
        world.post("boss", world.shop, "bai", &[&news], &[]).await;
        world.move_unit(world.north, world.south).await;
        world.move_unit(world.shop, world.south).await;
        world.split_off(world.south, "south", "spare").await;
        for _ in 0..3 {
            world.app.clock().advance(Duration::from_mins(20));
            world.settle().await;
        }
        let sent: Vec<String> = notifier.sent().iter().map(|one| one.kind.to_string()).collect();
        assert_eq!(sent, ["content.links_lost"]);
        let uri = format!("/entries?lost_links=true&org_id={}", world.south.as_uuid());
        let list = world.get("south", &uri).await;
        assert_eq!(list["data"][0]["slug"], "bai", "{list}");
    })
    .await
    .unwrap();
}

fn kinds(notifier: &FakeNotifier) -> Vec<String> {
    let mut all: Vec<String> = notifier.sent().iter().map(|one| one.kind.to_string()).collect();
    all.sort();
    all
}

async fn pass(world: &World, hours: u32) {
    for _ in 0..hours * 3 {
        world.app.clock().advance(Duration::from_mins(20));
        world.settle().await;
    }
}

async fn ask_review(world: &World, org: OrgId, slug: &str) {
    let post = draft(&world.app, "boss", org.as_uuid(), "post", slug).await;
    let uri = format!("/entries/{post}/request-review");
    let (status, body) = call(&world.app, "POST", &uri, "boss", None).await;
    assert!(status.is_success(), "{body}");
}

/// Khách chưa từng tách mà tắt rồi bật lại module: job làm bù chạy, nhưng tin đã báo thì không báo lại.
#[tokio::test]
async fn tat_roi_bat_module_khong_bao_lai() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let mine = notifier.clone();
        let plans = FakePlans::default();
        let builder = TestApp::builder(test).plans(&plans).provide::<dyn Notifier>(mine);
        let world = World::build(builder).await;
        let news = term(&world.app, "boss", world.north.as_uuid(), "category", "bac", None).await;
        world.post("boss", world.shop, "bai", &[&news], &[]).await;
        world.move_unit(world.shop, world.south).await;
        let acme = world.tenant("acme").await;
        let at =
            |parent: OrgId| json!({"org_id": world.shop.as_uuid(), "parent_id": parent.as_uuid()});
        let change = json!({"before": at(world.north), "after": at(world.south)});
        let moved = Delivered::new(acme.clone(), "organizations", UNIT_MOVED, change);
        OnMoved.handle(&moved).await.unwrap();
        ask_review(&world, world.south, "cho").await;
        pass(&world, 2).await;
        let before = kinds(&notifier);
        assert_eq!(before, ["content.links_lost", "content.reviews_waiting"]);
        // Event của bài này tới lúc module đã tắt, nên bật lại thì core xếp job làm bù.
        world.post("boss", world.south, "nua", &[], &[]).await;
        plans.set_modules(acme.id(), &[]);
        world.settle().await;
        plans.set_modules(acme.id(), &["content"]);
        pass(&world, 3).await;
        assert_eq!(kinds(&notifier), before);
        // Kể cả khi job làm bù được gọi thẳng.
        AfterSplit
            .handle(&Delivered::new(acme, "kernel", FINISHED, json!({"kind": "split"})))
            .await
            .unwrap();
        pass(&world, 2).await;
        assert_eq!(kinds(&notifier), before);
    })
    .await
    .unwrap();
}

/// Module tắt lúc tách: bật lại sau một giờ hay sau hai ngày thì bài đang chờ duyệt vẫn được báo, đúng một lần, kể cả khi event được giao lại.
#[tokio::test]
async fn tat_luc_tach_bat_lai_muon_van_bao_mot_lan() {
    for wait in [0_u32, 1, 48] {
        TestDatabase::run(async |test| {
            let notifier = Arc::new(FakeNotifier::new());
            let mine = notifier.clone();
            let plans = FakePlans::default();
            let builder = TestApp::builder(test).plans(&plans).provide::<dyn Notifier>(mine);
            let world = World::build(builder).await;
            ask_review(&world, world.north, "cho").await;
            let id = TenantId::from_uuid(world.north.as_uuid());
            if wait > 0 {
                plans.set_modules(id, &[]);
            }
            let north = world.split().await;
            pass(&world, wait).await;
            plans.set_modules(id, &["content"]);
            pass(&world, 3).await;
            assert_eq!(kinds(&notifier), ["content.reviews_waiting"], "chờ {wait} giờ");
            let again = Delivered::new(north, "kernel", FINISHED, json!({"kind": "split"}));
            AfterSplit.handle(&again).await.unwrap();
            pass(&world, 2).await;
            assert_eq!(kinds(&notifier).len(), 1, "giao lại event, chờ {wait} giờ");
        })
        .await
        .unwrap();
    }
}
