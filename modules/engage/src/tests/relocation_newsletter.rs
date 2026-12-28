//! Bản tin sau khi tách / gộp mà việc "vừa sang khách khác" bị lỡ, vì gói của khách nhận lúc đó chưa có module: job đối chiếu làm bù từ dấu trên
//! chính dòng dữ liệu. Kèm hai thứ đi theo người đăng ký: thông báo họ đã đọc là của khách nào, và lời từ chối với người đã gửi thư.

use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::module::Module as _;
use autoxide_kernel::privacy::SubjectConsents;
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::FakePlans;
use serde_json::{Value, json};
use uuid::Uuid;

use super::comments::{ok, published, setting, turn_on};
use super::newsletter::{ADA, API, PUBLIC, token_in};
use super::newsletter_purpose::register::Register;
use super::relocation::{BOB, EVE, HAN, SHARED, World, boss, rows};
use super::*;
use crate::newsletter::entity::{Blocked, Campaign, Consent, Delivery, Request};
use crate::newsletter::{CLEANUP, Cleanup};

async fn planned(test: &TestDatabase) -> (World, FakePlans) {
    let plans = FakePlans::default();
    let world = World::with(test, |builder| builder.plans(&plans)).await;
    (world, plans)
}

/// Thêm module vào gói của `tenant`, rồi chạy tới khi yên.
async fn add_to_plan(world: &World, plans: &FakePlans, tenant: TenantId) {
    plans.set_modules(tenant, &["content", "engage"]);
    settle(world).await;
}

async fn settle(world: &World) {
    // Core nhận ra gói đã thêm module ở lượt rà mỗi giờ.
    for _ in 0..2 {
        world.app.clock().advance(Duration::from_hours(1));
        while world.app.deliver_events().await.unwrap() + world.app.run_jobs().await.unwrap() > 0 {}
    }
}

async fn block(world: &World, email: &str, org: Uuid) {
    let body = json!({"email": email, "note": "Gọi điện", "org_id": org});
    world.post("boss", &format!("{API}/blocked"), body).await;
}

async fn schedule(world: &World, who: &str, list: Uuid) -> Uuid {
    let draft = world.draft(who, list).await;
    let at = Timestamp::now() + Duration::from_days(5);
    world.post(who, &format!("{API}/campaigns/{draft}/schedule"), json!({ "at": at })).await;
    draft.parse().unwrap()
}

async fn campaign(tenant: &TenantContext, id: Uuid) -> (String, Option<String>) {
    let all: Vec<Campaign> = rows(tenant).await;
    let found = all.into_iter().find(|row| row.id == id).unwrap();
    (found.status, found.error_code)
}

fn bare(row: &Blocked) -> bool {
    (&row.email, &row.note, row.created_by) == (&None, &None, None)
}

const CHANGED: &str = "engage.newsletter_tenant_changed";

#[tokio::test]
async fn tach_khi_goi_chua_co_module_thi_lam_bu() {
    TestDatabase::run(async |test| {
        let (world, plans) = planned(test).await;
        let bac = world.list("boss", Some(world.north), "bac").await;
        let campaign_id = schedule(&world, "boss", bac).await;
        block(&world, HAN, world.root.as_uuid()).await;
        block(&world, EVE, world.north).await;
        // Khách mới mang ID của nút được tách.
        let new = TenantId::from_uuid(world.north);
        plans.set_modules(new, &["content"]);
        let moved = world.split().await;
        settle(&world).await;
        let copied = async || {
            let mut all: Vec<Blocked> = rows(&moved).await;
            all.retain(|row| row.set_at_org_id != row.org_id);
            assert_eq!(all.len(), 1, "lệnh chặn ở nút trên phải theo sang");
            all.pop().unwrap()
        };
        assert_eq!(copied().await.email.as_deref(), Some(HAN));
        // Module chưa chạy ở khách này: job dọn mỗi đêm, chạy cho mọi khách, vẫn bỏ email.
        let job = JobContext::for_database(moved.database().clone(), CLEANUP, Value::Null, 1)
            .declared_by(&crate::module().manifest());
        Cleanup.run(&job).await.unwrap();
        assert!(bare(&copied().await));
        assert_eq!(campaign(&moved, campaign_id).await.0, "scheduled");

        add_to_plan(&world, &plans, new).await;
        assert_eq!(campaign(&moved, campaign_id).await, ("failed".into(), Some(CHANGED.into())));
        // Dòng của chính nhánh thì còn nguyên email.
        let own: Vec<Blocked> = rows(&moved).await;
        assert!(own.iter().any(|row| row.email.as_deref() == Some(EVE)), "{own:?}");
        assert_eq!(world.import("north", bac, &[HAN, EVE]).await, (0, 0, 2));

        // Lỡ lần nữa, không phải vì tách: đợt của chính khách này còn job, không bị dừng.
        turn_on(&world.app, "north").await;
        world.sender("north").await;
        let again = schedule(&world, "north", bac).await;
        plans.set_modules(new, &["content"]);
        settle(&world).await;
        add_to_plan(&world, &plans, new).await;
        assert_eq!(campaign(&moved, again).await, ("scheduled".into(), None));
    })
    .await
    .unwrap();
}

/// Người của khách mới xem danh sách trước khi việc làm bù chạy: không thấy email, ghi chú của dòng chép.
#[tokio::test]
async fn dong_chep_khong_hien_email_ca_khi_chua_don() {
    TestDatabase::run(async |test| {
        let (world, plans) = planned(test).await;
        block(&world, HAN, world.root.as_uuid()).await;
        let new = TenantId::from_uuid(world.north);
        plans.set_modules(new, &["content"]);
        let moved = world.split().await;
        plans.set_modules(new, &["content", "engage"]);
        let all: Vec<Blocked> = rows(&moved).await;
        assert_eq!(all[0].email.as_deref(), Some(HAN), "chưa dọn");
        let read = async |method: &str, path: &str, body: Option<Value>| {
            ok(&world.app, method, path, "north", body).await
        };
        let list = read("GET", "/engage/newsletter/blocked", None).await;
        let email = Some(json!({"email": HAN}));
        let found = read("POST", "/engage/newsletter/blocked/search", email).await;
        let again = Some(json!({"email": HAN, "org_id": world.north}));
        let again = read("POST", "/engage/newsletter/blocked", again).await;
        for shown in [&list[0], &found[0], &again] {
            assert_eq!((&shown["email"], &shown["note"]), (&Value::Null, &Value::Null), "{shown}");
            assert_eq!(shown["id"], json!(all[0].id));
        }
        let email = Some(json!({"email": HAN}));
        let export = read("POST", "/engage/newsletter/data/export", email).await;
        assert_eq!(export["blocked"][0]["note"], Value::Null, "{export}");
    })
    .await
    .unwrap();
}

/// Gộp vào khách mà gói chưa có module: lời từ chối, dòng chép và đợt đang hẹn đều được làm bù, như khi event tới.
#[tokio::test]
async fn gop_khi_goi_chua_co_module_thi_lam_bu() {
    TestDatabase::run(async |test| {
        let (world, plans) = planned(test).await;
        let bac = world.list("boss", Some(world.north), "bac").await;
        world.join("boss", BOB, "bac").await;
        block(&world, HAN, world.root.as_uuid()).await;
        let moved = world.split().await;
        settle(&world).await;
        turn_on(&world.app, "north").await;
        world.sender("north").await;
        world.refuse_all("north", BOB).await;
        let campaign_id = schedule(&world, "north", bac).await;
        assert_eq!(rows::<Blocked>(&moved).await.len(), 2);

        let other = world.tenant("other").await;
        plans.set_modules(other.id(), &["content"]);
        let top = OrgId::from_uuid(other.id().as_uuid());
        world.app.merge_tenant("acme-north", "other", top).await.unwrap();
        settle(&world).await;
        add_to_plan(&world, &plans, other.id()).await;
        assert_eq!(campaign(&other, campaign_id).await, ("failed".into(), Some(CHANGED.into())));
        let all: Vec<Blocked> = rows(&other).await;
        assert!(all.iter().all(|row| row.set_at_org_id == row.org_id), "{all:?}");
        let refused =
            |org: Uuid| all.iter().any(|row| row.org_id == org && row.reason == "refused_all");
        assert!(refused(world.north) && refused(top.as_uuid()), "{all:?}");
        let copy = all.iter().find(|row| row.reason != "refused_all").unwrap();
        assert!(copy.org_id == world.north && bare(copy), "{copy:?}");
        assert_eq!(world.import("other", bac, &[BOB, HAN]).await, (0, 0, 2));
    })
    .await
    .unwrap();
}

async fn with_register(test: &TestDatabase) -> (World, FakePlans, Arc<Register>) {
    let (plans, register) = (FakePlans::default(), Arc::new(Register::default()));
    *register.version.lock().unwrap() = 1;
    let consents: Arc<dyn SubjectConsents> = register.clone();
    let world =
        World::with(test, |builder| builder.plans(&plans).provide::<dyn SubjectConsents>(consents))
            .await;
    setting(&world.app, "boss", "engage.newsletter_purpose", "newsletter").await;
    (world, plans, register)
}

async fn ask(world: &World, who: &str, email: &str, key: &str) {
    let lists = json!([{"key": key, "consent": true, "consent_version": 1}]);
    let body = json!({"email": email, "lists": lists, "notice_version": 1});
    world.post(who, &format!("{PUBLIC}/subscribe"), body).await;
}

/// "Phiên bản 1" của khách cũ không phải là "phiên bản 1" của khách mới, dù đăng ký đang chờ bấm link (BOB) hay job của nó đang hẹn chạy lại lúc khách
/// tách (EVE), và dù khách mới lỡ event "vừa tách xong".
#[tokio::test]
async fn thong_bao_da_doc_la_cua_khach_cu() {
    TestDatabase::run(async |test| {
        let (world, plans, register) = with_register(test).await;
        world.list("boss", Some(world.north), "bac").await;
        ask(&world, "boss", BOB, "bac").await;
        world.work().await;
        let first = token_in(&world.mailer.last().unwrap());
        ask(&world, "boss", EVE, "bac").await;
        // Trang xác nhận bị bỏ trong lúc chờ: job hỏng, hẹn chạy lại, và đi theo dòng chờ sang khách mới.
        ok(&world.app, "DELETE", "/kernel/settings/engage.link.newsletter_confirm", "boss", None)
            .await;
        // Core tách sau khi mọi job tới hạn đã chạy, và hẹn chạy lại xa gấp đôi sau mỗi lần hỏng: hỏng 8 lần thì lần sau cách ít nhất hai phút, máy chậm mấy
        // cũng không tới hạn trong lúc tách.
        for _ in 0..8 {
            world.app.clock().advance(Duration::from_mins(3));
            world.work().await;
        }
        let new = TenantId::from_uuid(world.north);
        plans.set_modules(new, &["content"]);
        let moved = world.split().await;
        assert_eq!(rows::<Request>(&moved).await.len(), 1, "EVE còn ở dòng chờ");
        plans.set_modules(new, &["content", "engage"]);
        turn_on(&world.app, "north").await;
        world.sender("north").await;
        setting(&world.app, "north", "engage.newsletter_purpose", "newsletter").await;
        world.mailer.clear();
        settle(&world).await;
        let second = token_in(&world.mailer.to(EVE).pop().unwrap());
        for (email, token) in [(BOB, &first), (EVE, &second)] {
            let answer = world.request("confirm", token).host(SHARED).send().await.unwrap();
            assert_eq!(answer.json()["code"], "engage.newsletter_notice_changed", "{email}");
            assert_eq!(register.says(new, email), None);
        }
        // Đăng ký lại ở khách mới, sau khi đọc thông báo của khách mới, thì được.
        world.mailer.clear();
        ask(&world, "north", BOB, "bac").await;
        world.work().await;
        let token = token_in(&world.mailer.last().unwrap());
        assert_eq!(world.open(SHARED, "confirm", &token).await, StatusCode::OK);
        assert_eq!(register.says(new, BOB), Some(true));
    })
    .await
    .unwrap();
}

/// ADA chỉ đăng ký ở nhánh Bắc, nhận thư do khách cũ gửi, rồi Bắc tách đi. Từ chối mọi bản tin từ lá thư đó là từ chối với cả người đã gửi: khách cũ có
/// bằng chứng, báo lại một thư, rút đồng ý ở sổ chung. Khách thứ ba chỉ được báo để thôi gửi thì không nhận email của ADA.
#[tokio::test]
async fn tu_choi_tu_thu_cu_co_bang_chung_o_nguoi_gui() {
    TestDatabase::run(async |test| {
        let (world, _, register) = with_register(test).await;
        let acme = world.tenant("acme").await;
        let bac = world.list("boss", Some(world.north), "bac").await;
        world.mailer.clear();
        ask(&world, "boss", ADA, "bac").await;
        world.work().await;
        let token = token_in(&world.mailer.last().unwrap());
        assert_eq!(world.open(SHARED, "confirm", &token).await, StatusCode::OK);
        assert_eq!(register.says(acme.id(), ADA), Some(true));
        let click = world.campaign("boss", bac, ADA).await;
        world.split().await;
        let south = OrgId::from_uuid(world.south);
        let third = world.app.split_tenant("acme", south, "acme-south", "spare2").await.unwrap();
        world.app.users().set("south", boss().in_tenant(third.id()));
        settle(&world).await;
        assert!(rows::<Delivery>(&acme).await.is_empty(), "thư đã theo nhánh Bắc");

        let refuse = async || {
            world.mailer.clear();
            let uri = format!("{PUBLIC}/preferences?token={click}");
            let request = world.app.put(&uri).host(SHARED).json(json!({"unsubscribe_all": true}));
            assert_eq!(request.send().await.unwrap().status_code(), StatusCode::OK);
            world.work().await;
            world.mailer.to(ADA).len()
        };
        let log = async |tenant: &TenantContext| {
            let mut all: Vec<Consent> = rows(tenant).await;
            all.retain(|row| row.action != "confirmed" && row.channel == "preferences");
            all.into_iter().map(|row| (row.action, row.org_id, row.email)).collect::<Vec<_>>()
        };
        assert_eq!(refuse().await, 2, "mỗi người gửi một thư báo: khách mới và khách cũ");
        let first = log(&acme).await;
        let named = |action: &str| (action.to_owned(), world.root.as_uuid(), Some(ADA.to_owned()));
        assert!(first.contains(&named("unsubscribed")), "{first:?}");
        assert_eq!(register.says(acme.id(), ADA), Some(false));
        let kept: Vec<Blocked> = rows(&acme).await;
        assert!(kept.len() == 1 && kept[0].email.is_none(), "{kept:?}");
        assert_eq!(log(&third).await, []);
        let told: Vec<Blocked> = rows(&third).await;
        assert!(told.len() == 1 && bare(&told[0]), "{told:?}");
        // Bấm lại: không ghi, không gửi thêm.
        assert_eq!(refuse().await, 0);
        assert_eq!(log(&acme).await, first);
    })
    .await
    .unwrap();
}

/// Khách đã gửi thư gộp vào khách khác: khách nhận nó nay là người gửi, nên có bằng chứng và gửi thư báo như nó.
#[tokio::test]
async fn nguoi_gui_da_gop_vao_khach_khac() {
    TestDatabase::run(async |test| {
        let (world, _, _) = with_register(test).await;
        let bac = world.list("boss", Some(world.north), "bac").await;
        world.mailer.clear();
        ask(&world, "boss", ADA, "bac").await;
        world.work().await;
        let token = token_in(&world.mailer.last().unwrap());
        assert_eq!(world.open(SHARED, "confirm", &token).await, StatusCode::OK);
        let click = world.campaign("boss", bac, ADA).await;
        world.split().await;
        let other = world.tenant("other").await;
        let top = OrgId::from_uuid(other.id().as_uuid());
        world.app.merge_tenant("acme", "other", top).await.unwrap();
        settle(&world).await;
        world.mailer.clear();
        let uri = format!("{PUBLIC}/preferences?token={click}");
        let request = world.app.put(&uri).host(SHARED).json(json!({"unsubscribe_all": true}));
        assert_eq!(request.send().await.unwrap().status_code(), StatusCode::OK);
        world.work().await;
        assert_eq!(world.mailer.to(ADA).len(), 2, "khách mới và khách đã nhận người gửi");
        let log: Vec<Consent> = rows(&other).await;
        assert!(log.iter().any(|row| row.channel == "preferences"), "{log:?}");
    })
    .await
    .unwrap();
}

/// Lỡ một event không liên quan rồi chạy bù: dòng người quản trị đã gỡ ở nút gốc không tự hiện lại.
#[tokio::test]
async fn lam_bu_khong_dung_lai_dong_da_go() {
    TestDatabase::run(async |test| {
        let (world, plans) = planned(test).await;
        let acme = world.tenant("acme").await;
        world.list("boss", Some(world.north), "bac").await;
        world.join("boss", BOB, "bac").await;
        world.refuse_all("boss", BOB).await;
        let all: Vec<Blocked> = rows(&acme).await;
        let root = all.iter().find(|row| row.org_id == world.root.as_uuid()).unwrap();
        let uri = format!("/engage/newsletter/blocked/{}", root.id);
        ok(&world.app, "DELETE", &uri, "boss", None).await;
        let entry = published(&world.app, "boss", "bai", None).await;
        let ids =
            async || rows::<Blocked>(&acme).await.iter().map(|row| row.id).collect::<Vec<_>>();
        let before = ids().await;
        assert_eq!(before.len(), all.len() - 1);
        plans.set_modules(acme.id(), &["content"]);
        ok(&world.app, "DELETE", &format!("/content/entries/{entry}"), "boss", None).await;
        settle(&world).await;
        add_to_plan(&world, &plans, acme.id()).await;
        assert_eq!(ids().await, before);
    })
    .await
    .unwrap();
}
