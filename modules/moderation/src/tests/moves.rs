//! Tách một nhánh, gộp hai khách, khi đang có từ khoá riêng, từ mặc định đã tắt, mục chờ xem và tin chưa kịp báo.
//!
//! Từ khoá và từ đã tắt là cài đặt của MỘT cửa hàng: khách mới có bản chép, còn khi gộp thì cài đặt của khách nhận được giữ nguyên.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_notifications::api::{Notification, Notifier, Recipient};

use super::ai_kit::{Robot, settings};
use super::*;
use crate::entity::{AiCheck, KeywordRow, State};

/// Khách `acme` có một nhánh `north`, chưa tách.
struct Family {
    app: TestApp,
    shelf: Arc<Shelf>,
    told: Arc<FakeNotifier>,
    robot: Arc<Robot>,
    acme: TenantContext,
    top: OrgId,
    north: OrgId,
}

fn every() -> impl Iterator<Item = String> {
    ALL.iter().map(|name| (*name).to_owned())
}

async fn family(test: &TestDatabase) -> Family {
    let (shelf, told) = (Arc::new(Shelf::default()), Arc::new(FakeNotifier::new()));
    let robot = Arc::new(Robot::default());
    let app = TestApp::builder(test)
        .tenant("acme")
        .placement("spare")
        .principal_in("acme", "boss", Principal::new(Uuid::from_u128(0xada), every()))
        .provide::<dyn Notifier>(told.clone())
        .module(Shop(shelf.clone()))
        .module(crate::module_with(robot.clone()))
        .build()
        .await
        .unwrap();
    app.clock().set(Timestamp::parse_rfc3339("2026-09-01T02:00:00Z").unwrap());
    let acme = app.tenant("acme").await.unwrap();
    let north = OrgId::from_uuid(Uuid::now_v7());
    let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
    let top = OrgTree::insert_root(&write, acme.id()).await.unwrap();
    OrgTree::insert(&write, acme.id(), north, top, 8).await.unwrap();
    write.commit().await.unwrap();
    Family { app, shelf, told, robot, acme, top, north }
}

impl Family {
    /// Nhánh `north` thành khách `acme-north`; `goes` đi theo. Người `north` có mọi quyền ở đó.
    async fn split(&self, goes: &[Uuid]) -> TenantContext {
        self.shelf.send(&self.acme, "acme-north", goes, &[]);
        let new = self.app.split_tenant("acme", self.north, "acme-north", "spare").await.unwrap();
        let boss = Principal::new(Uuid::from_u128(0xada), every()).in_tenant(new.id());
        self.app.users().set("north", boss);
        new
    }

    /// Gộp `acme-north` về `acme`; `goes` đi theo.
    async fn merge(&self, from: &TenantContext, goes: &[Uuid]) {
        self.shelf.send(from, "acme", goes, &[]);
        self.app.merge_tenant("acme-north", "acme", self.top).await.unwrap();
    }

    /// Mọi việc đang chờ, kể cả lượt quét lại sau khi từ khoá đổi.
    async fn calm(&self) {
        self.after(Duration::from_mins(2)).await;
    }

    async fn after(&self, time: Duration) {
        settle(&self.app).await;
        self.app.clock().advance(time);
        settle(&self.app).await;
    }

    async fn sells(&self, tenant: &TenantContext, unit: OrgId, name: &str) -> Uuid {
        let id = self.shelf.put(tenant, unit.as_uuid(), name);
        saved(tenant, id).await;
        id
    }

    async fn switch(&self, who: &str, group: &str, enabled: bool) {
        let body = json!({"enabled": enabled});
        ok(&self.app, who, "PUT", &format!("/defaults/{group}"), Some(body)).await;
    }

    async fn phrases(&self, who: &str) -> Vec<String> {
        let list = ok(&self.app, who, "GET", "/keywords", None).await;
        let rows = list["data"].as_array().unwrap();
        rows.iter().map(|row| text(row, "phrase").to_owned()).collect()
    }

    /// Các nút được báo từ lần hỏi trước, mỗi tin một dòng.
    fn told(&self) -> Vec<Vec<Uuid>> {
        let units = |one: &Notification| match &one.recipient {
            Recipient::HoldersAcross(group) => group.units.iter().map(|share| share.unit).collect(),
            other => panic!("{other:?}"),
        };
        let told = self.told.sent().iter().map(units).collect();
        self.told.clear();
        told
    }
}

/// Công ty mẹ đã BẬT LẠI một nhóm trong lúc nhánh ở riêng; hay chỉ nhánh tự tắt nhóm đó: gộp về thì nhóm vẫn bật, mục đang chờ còn nguyên.
#[tokio::test]
async fn gop_ve_khong_tat_nhom_cua_khach_nhan() {
    TestDatabase::run(async |test| {
        let family = family(test).await;
        // Tắt trước khi tách: hai bên cùng có dòng "đã tắt".
        family.switch("boss", "e-cigarettes", false).await;
        family.calm().await;
        let new = family.split(&[]).await;
        family.calm().await;
        family.switch("boss", "e-cigarettes", true).await;
        // Nhóm này chỉ nhánh tắt.
        family.switch("north", "tobacco", false).await;
        for name in ["Pod vị nho", "Thuốc lá điếu"] {
            family.sells(&family.acme, family.top, name).await;
        }
        family.calm().await;
        let before = titles(&family.app, "boss", "").await;
        assert_eq!(before.len(), 2, "{before:?}");
        family.merge(&new, &[]).await;
        family.calm().await;
        assert_eq!(titles(&family.app, "boss", "").await, before);
        let defaults = ok(&family.app, "boss", "GET", "/defaults", None).await.to_string();
        assert!(!defaults.contains("\"enabled\":false"), "{defaults}");
    })
    .await
    .unwrap();
}

/// Từ khoá bên nhận đã xoá không sống lại, từ bên nhận đã sửa không bị đổi, từ riêng của nhánh không sang. Hàng của nhánh được xét bằng từ khoá của
/// bên nhận: có mục mới, và mục chỉ khớp từ của nhánh thì đóng.
#[tokio::test]
async fn gop_ve_giu_tu_khoa_cua_khach_nhan() {
    TestDatabase::run(async |test| {
        let family = family(test).await;
        let mut made = Vec::new();
        for phrase in ["chổi lúa", "nón lá"] {
            let body = json!({"phrase": phrase});
            let row = ok(&family.app, "boss", "POST", "/keywords", Some(body)).await;
            made.push(text(&row["data"], "id").to_owned());
        }
        let goes = [
            family.sells(&family.acme, family.north, "Chổi lúa loại một").await,
            family.sells(&family.acme, family.north, "Quạt nan").await,
        ];
        family.calm().await;
        let new = family.split(&goes).await;
        family.calm().await;
        assert_eq!(family.phrases("north").await.len(), 2, "khách mới có bản chép");
        assert_eq!(titles(&family.app, "north", "").await, ["Chổi lúa loại một"]);

        let send = async |method: &str, id: &str, body: Option<Value>| {
            send(&family.app, "boss", method, &format!("/keywords/{id}"), "*", body).await.0
        };
        assert_eq!(send("DELETE", &made[0], None).await, StatusCode::NO_CONTENT);
        let off = json!({"match_accents": false, "except": [], "enabled": false});
        assert_eq!(send("PUT", &made[1], Some(off)).await, StatusCode::OK);
        ok(&family.app, "boss", "POST", "/keywords", Some(json!({"phrase": "quạt nan"}))).await;
        ok(&family.app, "north", "POST", "/keywords", Some(json!({"phrase": "từ của nhánh"})))
            .await;
        family.calm().await;
        family.merge(&new, &goes).await;
        family.calm().await;
        assert_eq!(family.phrases("boss").await, ["nón lá", "quạt nan"]);
        let read = family.acme.db().read_latest();
        let own = read.find::<KeywordRow>().filter(KeywordRow::ENABLED.eq(false));
        assert_eq!(own.count().await.unwrap(), 1, "từ bên nhận đã tắt vẫn tắt");
        assert_eq!(titles(&family.app, "boss", "").await, ["Quạt nan"]);
    })
    .await
    .unwrap();
}

/// Mục mở ra ngay trước lúc tách, tin báo chưa kịp gửi: người của khách mới được báo, đúng một lần; khách cũ báo phần của mình như thường.
#[tokio::test]
async fn tach_khi_tin_chua_kip_gui() {
    TestDatabase::run(async |test| {
        let family = family(test).await;
        family.sells(&family.acme, family.top, "Pod ở lại").await;
        let goes = family.sells(&family.acme, family.north, "Vape đi theo").await;
        settle(&family.app).await;
        assert_eq!(family.told(), Vec::<Vec<Uuid>>::new());
        let new = family.split(&[goes]).await;
        family.after(Duration::from_mins(11)).await;
        let mut told = family.told();
        told.sort();
        let mut units = [vec![family.top.as_uuid()], vec![root_of(new.id()).as_uuid()]];
        units.sort();
        assert_eq!(told, units);
        family.after(Duration::from_hours(30)).await;
        assert_eq!(family.told(), Vec::<Vec<Uuid>>::new());
    })
    .await
    .unwrap();
}

/// Gộp khi khách sắp biến mất còn mục chưa báo, và bên nhận vừa báo xong phần của mình: mục vừa sang vẫn được báo. Không có gì chưa báo thì gộp
/// không sinh tin nào.
#[tokio::test]
async fn gop_khi_tin_chua_kip_gui() {
    TestDatabase::run(async |test| {
        let family = family(test).await;
        let new = family.split(&[]).await;
        family.calm().await;
        let late = family.sells(&new, root_of(new.id()), "Vape của nhánh").await;
        settle(&family.app).await;
        // Bên nhận báo xong sau khi mục của nhánh đã mở, mà tin của nhánh thì chưa tới giờ.
        family.app.clock().advance(Duration::from_mins(2));
        let write = family.acme.db().begin_write().await.unwrap();
        crate::rescan::lock_state(&write, &family.acme).await.unwrap();
        let now = Some(Timestamp::now());
        write
            .update::<State>()
            .set(State::NOTIFIED_AT, now)
            .filter(State::REVISION.gte(0))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        family.merge(&new, &[late]).await;
        family.after(Duration::from_mins(11)).await;
        assert_eq!(family.told(), [[family.top.as_uuid()]]);
        family.after(Duration::from_hours(30)).await;
        assert_eq!(family.told(), Vec::<Vec<Uuid>>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gop_khi_da_bao_het_thi_khong_bao_lai() {
    TestDatabase::run(async |test| {
        let family = family(test).await;
        let new = family.split(&[]).await;
        let mine = family.sells(&new, root_of(new.id()), "Vape của nhánh").await;
        family.sells(&family.acme, family.top, "Pod của mẹ").await;
        family.after(Duration::from_mins(11)).await;
        assert_eq!(family.told().len(), 2);
        family.app.clock().advance(Duration::from_hours(48));
        family.merge(&new, &[mine]).await;
        family.after(Duration::from_hours(30)).await;
        assert_eq!(family.told(), Vec::<Vec<Uuid>>::new());
        assert_eq!(titles(&family.app, "boss", "").await.len(), 2);
    })
    .await
    .unwrap();
}

/// Khách nhận không bật AI: việc của AI vừa sang theo hàng không được kể là đang chờ, vì không ai sẽ làm. Bật lên thì chúng được làm.
#[tokio::test]
async fn viec_cua_ai_sang_khach_khong_bat_ai() {
    TestDatabase::run(async |test| {
        let family = family(test).await;
        let new = family.split(&[]).await;
        family.calm().await;
        let on = Some(settings(json!({"daily_limit": 1})));
        ok(&family.app, "north", "PUT", "/ai", on).await;
        let unit = root_of(new.id());
        let goes =
            [family.sells(&new, unit, "Một XẤU").await, family.sells(&new, unit, "Hai XẤU").await];
        family.calm().await;
        assert_eq!(family.robot.take().len(), 1, "hết lượt trong ngày, còn một món chờ");
        let waiting = async |who: &str| {
            ok(&family.app, who, "GET", "/ai", None).await["data"]["waiting"].as_i64().unwrap()
        };
        assert_eq!(waiting("north").await, 1);
        family.merge(&new, &goes).await;
        family.calm().await;
        let read = family.acme.db().read_latest();
        let rows = read.find::<AiCheck>();
        assert_eq!(rows.filter(AiCheck::DUE_AT.is_not_null()).count().await.unwrap(), 1);
        assert_eq!(waiting("boss").await, 0);
        assert!(family.robot.take().is_empty());

        ok(&family.app, "boss", "PUT", "/ai", Some(settings(json!({"daily_limit": 5})))).await;
        family.calm().await;
        assert_eq!(family.robot.take().len(), 1);
        assert_eq!(titles(&family.app, "boss", "").await.len(), 2);
        assert_eq!(waiting("boss").await, 0);
    })
    .await
    .unwrap();
}
