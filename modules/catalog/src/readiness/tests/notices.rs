//! Báo hàng bị ngừng bán, sắp ngừng: gộp, không trùng, đúng nút, và gửi thật qua module `notifications`.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::time::{Date, Duration};
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_notifications::api::{Notification, Notifier, Recipient};
use autoxide_testkit::{TestDatabase, http::Method};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::readiness::entity::{STOPPED, SaleIssue, WAITING};
use crate::readiness::notice::{Notices, PRODUCTS_AT_RISK, PRODUCTS_STOPPED};
use crate::rules::tests::morning;
use crate::tests::{id, ok_as, simple};

const GENERAL: [&str; 3] = ["xuat-xu", "don-vi-chiu-trach-nhiem", "dia-chi-chiu-trach-nhiem"];

async fn world(test: &TestDatabase) -> (World, Arc<FakeNotifier>) {
    let notifier = Arc::new(FakeNotifier::new());
    let given: Arc<dyn Notifier> = notifier.clone();
    let world = World::extended(test, |builder| builder.provide::<dyn Notifier>(given)).await;
    (world, notifier)
}

/// Hàng đang bán của nút `org`.
async fn selling_at(world: &World, org: Uuid, name: &str, category: &str) -> Value {
    let mut body = simple(name, &crate::text::slug_from(name).unwrap());
    body["org_id"] = json!(org);
    body["category_ids"] = json!([category]);
    let made = ok(&world.app, "POST", "/products", Some(body)).await;
    world.fill(&made, &GENERAL).await;
    world.open(&made).await
}

fn unit(notice: &Notification) -> Uuid {
    let Recipient::Holders(group) = &notice.recipient else { panic!("{notice:?}") };
    assert_eq!(group.permission, "catalog.publish");
    assert!(group.inherited && !group.below && !group.members, "đúng người được mở bán ở nút đó");
    group.unit
}

/// (loại, nút, số hàng) đã gửi, theo thứ tự.
fn told(notifier: &FakeNotifier) -> Vec<(String, Uuid, i64)> {
    let sent = notifier.sent();
    let sent = sent.iter();
    sent.map(|one| (one.kind.clone(), unit(one), one.params["count"].as_i64().unwrap())).collect()
}

/// Cấm bán làm ngừng hàng của hai nút: mỗi nút một thông báo có tổng số, không tên hàng; chạy lại, ngày sau không báo lại.
#[tokio::test]
async fn gop_theo_nut_va_khong_bao_lai() {
    TestDatabase::run(async |test| {
        let (world, notifier) = world(test).await;
        let (a, b) = (world.tree.a.as_uuid(), world.tree.b.as_uuid());
        let other = world.grouped("Khác", &["label-other"]).await;
        for at in 0..5 {
            selling_at(&world, a, &format!("BiMat{at}"), &other).await;
        }
        selling_at(&world, b, "BiMatB", &other).await;
        world.rule(json!({"kind": "ban", "reason": "Thu hồi"})).await;
        world.go(morning(1, 2) + Duration::from_mins(5));
        world.work().await;
        let stopped = PRODUCTS_STOPPED.key().to_owned();
        let mut found = told(&notifier);
        found.sort();
        let mut wanted = vec![(stopped.clone(), a, 5), (stopped, b, 1)];
        wanted.sort();
        assert_eq!(found, wanted);
        for notice in notifier.sent() {
            assert!(!notice.params.to_string().contains("BiMat"), "{notice:?}");
            assert_eq!(notice.params["banned"], notice.params["count"], "lý do");
            let link = format!("/catalog/sale-issues?state=stopped&org_id={}", unit(&notice));
            assert_eq!(notice.link, Some(link));
        }
        // Chỗ xem danh sách: lọc theo nút, và không mở rộng phạm vi của người hỏi.
        let count = async |who: &str, org: Uuid| {
            let uri = format!("/sale-issues?state=stopped&org_id={org}");
            ok_as(&world.app, who, "GET", &uri, None).await.as_array().unwrap().len()
        };
        assert_eq!((count("ada", a).await, count("ada", b).await), (5, 1));
        assert_eq!((count("north", a).await, count("north", b).await), (5, 0));
        for day in [1, 2] {
            world.go(morning(day, 3));
            start_of_day(&world).await;
            start_of_day(&world).await;
        }
        assert_eq!(notifier.calls().len(), 2, "không gọi lại lần nào");
    })
    .await
    .unwrap();
}

/// Giấy sắp hết hạn: báo một lần cho ngày ngừng đó; đổi ngày ngừng thì là mốc mới; tới ngày thì báo đã ngừng.
#[tokio::test]
async fn sap_ngung_bao_mot_lan_moi_moc() {
    TestDatabase::run(async |test| {
        let (world, notifier) = world(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        world.rule(json!({"kind": "document", "document_kind": "giay", "reason": "x"})).await;
        let made = world.draft("Hộp", &[&other]).await;
        let paper = |number: &str, until: &str| {
            Some(json!({"kind": "giay", "number": number, "issuer": "x", "expires_on": until, "product_ids": [id(&made)]}))
        };
        ok(app, "POST", "/documents", paper("1", "2027-04-10")).await;
        world.open(&made).await;
        start_of_day(&world).await;
        assert_eq!(told(&notifier), [], "còn hơn 30 ngày");
        for day in 12..15 {
            world.go(morning(day, 3));
            start_of_day(&world).await;
        }
        let root = world.tree.root.as_uuid();
        let risk = (PRODUCTS_AT_RISK.key().to_owned(), root, 1);
        assert_eq!(told(&notifier), std::slice::from_ref(&risk));
        let first = &notifier.sent()[0];
        assert_eq!((&first.params["stop_on"], &first.params["expired"]), (&json!("2027-04-11"), &json!(1)));
        // Thêm một thứ thiếu cùng ngày ngừng: cùng một mốc.
        let same_day = json!({"kind": "attribute", "attribute": "bao-hanh", "reason": "x", "effective_from": "2027-04-11"});
        world.rule(same_day).await;
        world.go(morning(16, 3));
        start_of_day(&world).await;
        assert_eq!(issues(&world).await[0]["problems"].as_array().unwrap().len(), 2);
        assert_eq!(told(&notifier).len(), 1);
        // Một quy tắc nữa tới sớm hơn: mốc mới.
        world.rule(json!({"kind": "ban", "reason": "x", "effective_from": "2027-04-01"})).await;
        world.go(morning(17, 3));
        start_of_day(&world).await;
        start_of_day(&world).await;
        assert_eq!(told(&notifier), [risk.clone(), risk.clone()]);
        assert_eq!(notifier.sent()[1].params["banned"], 1);
        world.go(morning(1, 4));
        start_of_day(&world).await;
        start_of_day(&world).await;
        assert_eq!(told(&notifier), [risk.clone(), risk, (PRODUCTS_STOPPED.key().to_owned(), root, 1)]);
    })
    .await
    .unwrap();
}

/// Dòng cảnh báo có từ trước khi có thông báo (cột mới còn NULL) được báo một lần; hàng đã ngừng từ trước thì không.
#[tokio::test]
async fn dong_co_tu_ban_truoc() {
    TestDatabase::run(async |test| {
        let (world, notifier) = world(test).await;
        let other = world.grouped("Khác", &["label-other"]).await;
        let banned = world.grouped("Cấm", &["label-other"]).await;
        world.selling("Hộp", &[&other]).await;
        world.selling("Lọ", &[&banned]).await;
        let ban = |category: &str, from: &str| json!({"kind": "ban", "reason": "x", "category_id": category, "effective_from": from});
        world.rule(ban(&banned, "2027-02-02")).await;
        world.rule(ban(&other, "2027-02-20")).await;
        world.go(morning(2, 2));
        start_of_day(&world).await;
        notifier.clear();
        let old = world.app.default_tenant().db().begin_write().await.unwrap();
        let update = old.update::<SaleIssue>().set(SaleIssue::NOTICE_ID, None);
        assert_eq!(update.set(SaleIssue::REASON, None).filter(SaleIssue::STATE.is_not_null()).exec().await.unwrap(), 2);
        old.commit().await.unwrap();
        world.go(morning(3, 2));
        start_of_day(&world).await;
        start_of_day(&world).await;
        let root = world.tree.root.as_uuid();
        assert_eq!(told(&notifier), [(PRODUCTS_AT_RISK.key().to_owned(), root, 1)]);
    })
    .await
    .unwrap();
}

/// Người bán tự ngừng bán, kể cả hàng đang có cảnh báo hay vừa bị đánh dấu mà chưa báo: không báo.
#[tokio::test]
async fn tu_ngung_ban_thi_khong_bao() {
    TestDatabase::run(async |test| {
        let (world, notifier) = world(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let plain = world.selling("Thường", &[&other]).await;
        let warned = world.selling("Cảnh báo", &[&other]).await;
        world.rule(json!({"kind": "ban", "reason": "x", "effective_from": "2027-02-20"})).await;
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&plain)), None).await;
        start_of_day(&world).await;
        assert_eq!(told(&notifier).len(), 1);
        assert_eq!(told(&notifier)[0].2, 1, "chỉ hàng còn đang bán");
        // Như thể lượt kiểm vừa ghi mà chưa kịp báo.
        let tenant = app.default_tenant();
        let mark = tenant.db().begin_write().await.unwrap();
        let of_it = SaleIssue::PRODUCT_ID.eq(id(&warned).parse().unwrap());
        mark.update::<SaleIssue>()
            .set(SaleIssue::NOTICE_ID, Some(WAITING))
            .filter(of_it)
            .exec()
            .await
            .unwrap();
        mark.commit().await.unwrap();
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&warned)), None).await;
        world.go(morning(20, 2));
        start_of_day(&world).await;
        assert_eq!(notifier.calls().len(), 1);
    })
    .await
    .unwrap();
}

/// `each` dòng đang chờ báo ở mỗi nút của `units`, ghi thẳng.
async fn waiting(world: &World, units: &[Uuid], each: usize) {
    let tenant = world.app.default_tenant();
    let transaction = tenant.db().begin_write().await.unwrap();
    let now = world.app.clock().now();
    for org in units {
        for _ in 0..each {
            let row = SaleIssue {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: *org,
                product_id: Uuid::now_v7(),
                state: STOPPED.to_owned(),
                stop_on: "2027-02-01".parse::<Date>().unwrap(),
                problems: "[]".to_owned(),
                reason: Some("expired".to_owned()),
                notice_id: Some(WAITING),
                created_at: now,
                updated_at: now,
            };
            transaction.insert(row).exec().await.unwrap();
        }
    }
    transaction.commit().await.unwrap();
}

/// Nhiều máy cùng gom một lúc: mỗi dòng thuộc đúng một lượt báo. Số câu truy vấn không theo số hàng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_may_cung_bao() {
    TestDatabase::run(async |test| {
        let (world, notifier) = world(test).await;
        let units = [world.tree.a.as_uuid(), world.tree.b.as_uuid()];
        let tenant = world.app.default_tenant();
        let notices = Notices::installed();
        for round in 0..5 {
            // Ra khỏi mức của giờ trước.
            world.go(morning(1, 2) + Duration::from_hours(2 * round));
            notifier.clear();
            waiting(&world, &units, 20).await;
            let one = || notices.announce(&tenant);
            let (a, b, c, d) = tokio::join!(one(), one(), one(), one());
            for done in [a, b, c, d] {
                done.unwrap();
            }
            // Hai worker cùng chạy job.
            let (x, y) = tokio::join!(world.app.run_jobs(), world.app.run_jobs());
            x.unwrap();
            y.unwrap();
            world.work().await;
            for unit in units {
                let counts = told(&notifier).into_iter().filter(|one| one.1 == unit);
                assert_eq!(counts.map(|one| one.2).collect::<Vec<_>>(), [20], "một lượt, đủ số");
            }
        }
        let mut statements = Vec::new();
        for (day, each) in [(3, 1), (4, 60)] {
            world.go(morning(day, 2));
            waiting(&world, &units, each).await;
            let (done, run) = world.app.statements(notices.announce(&tenant)).await;
            done.unwrap();
            statements.push(run.len());
        }
        assert_eq!(statements[0], statements[1], "không theo số hàng");
    })
    .await
    .unwrap();
}

/// Hai lượt kiểm khác nhau (đầu ngày, và quy tắc vừa đổi) chạy cùng lúc trên cùng hàng: mỗi hàng chỉ được đếm một lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_luot_kiem_cung_luc() {
    TestDatabase::run(async |test| {
        let (world, notifier) = world(test).await;
        let other = world.grouped("Khác", &["label-other"]).await;
        for at in 0..7 {
            world.selling(&format!("H{at}"), &[&other]).await;
        }
        start_of_day(&world).await;
        world.rule(json!({"kind": "ban", "reason": "x", "effective_from": "2027-02-02"})).await;
        world.go(morning(2, 2));
        let transaction = world.app.default_tenant().db().begin_write().await.unwrap();
        let jobs = autoxide_kernel::job::JobQueue::new("catalog");
        let tenant = world.app.default_tenant();
        crate::readiness::job::recheck_soon(&jobs, &transaction, &tenant).await.unwrap();
        transaction.commit().await.unwrap();
        world.go(morning(2, 2) + Duration::from_mins(5));
        while {
            let run = || world.app.run_jobs();
            let (a, b, c) = tokio::join!(run(), run(), run());
            a.unwrap() + b.unwrap() + c.unwrap() > 0
        } {}
        world.work().await;
        let told = told(&notifier);
        assert_eq!(told.iter().map(|one| one.2).sum::<i64>(), 7, "{told:?}");
    })
    .await
    .unwrap();
}

/// Người ở trụ sở nhận của mọi nút: mỗi giờ tối đa 10 lượt, để giới hạn 20 thông báo mỗi giờ của core không bỏ mất cái nào.
#[tokio::test]
async fn nhieu_nut_thi_gian_ra() {
    TestDatabase::run(async |test| {
        let (world, notifier) = world(test).await;
        let units: Vec<Uuid> = (0..23).map(|_| Uuid::now_v7()).collect();
        waiting(&world, &units, 1).await;
        let (notices, tenant) = (Notices::installed(), world.app.default_tenant());
        notices.announce(&tenant).await.unwrap();
        // Lượt kiểm khác trong cùng giờ không có mức riêng.
        waiting(&world, &units[..5], 1).await;
        notices.announce(&tenant).await.unwrap();
        // 5 nút đầu nằm trong 10 nút đã báo ở giờ đầu, nên lượt thứ hai là 5 thông báo nữa.
        for (hour, wanted) in [(0, 10), (1, 20), (2, 28), (3, 28)] {
            world.go(morning(1, 2) + Duration::from_mins(62 * hour));
            world.work().await;
            assert_eq!(told(&notifier).len(), wanted, "giờ {hour}");
        }
    })
    .await
    .unwrap();
}

/// Không có module `notifications`: hàng vẫn ngừng đúng ngày, và không để lại dấu chờ nào cho lúc cài nó về sau.
#[tokio::test]
async fn khong_cai_notifications() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let other = world.grouped("Khác", &["label-other"]).await;
        let made = world.selling("Hộp", &[&other]).await;
        world.rule(json!({"kind": "ban", "reason": "x", "effective_from": "2027-02-02"})).await;
        world.go(morning(2, 2));
        start_of_day(&world).await;
        assert_eq!(world.status(&made).await, "inactive");
        let read = world.app.default_tenant();
        let rows = read.db().read_latest().find::<SaleIssue>().all().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_ne!(rows[0].notice_id, Some(WAITING));
    })
    .await
    .unwrap();
}

/// Chỗ test dùng phần thử nghiệm của core: khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use std::sync::Arc;

    use autoxide_kernel::unstable::access::{HolderKind, PermissionHolders};
    use autoxide_testkit::{FakeHolders, TestAppBuilder};
    use uuid::Uuid;

    use crate::rules::tests::World;

    #[derive(Default)]
    pub(super) struct Holders(Arc<FakeHolders>);

    impl Holders {
        pub(super) fn extend<'a>(&self, builder: TestAppBuilder<'a>) -> TestAppBuilder<'a> {
            builder
                .provide::<dyn PermissionHolders>(self.0.clone())
                .module(autoxide_notifications::module())
        }

        /// `user` mở bán được ở nút `org`.
        pub(super) fn publisher(&self, world: &World, org: Uuid, user: u128) {
            let tenant = world.app.default_tenant().id();
            let org = autoxide_kernel::tenancy::OrgId::from_uuid(org);
            let permission = crate::permissions::CATALOG_PUBLISH.permission();
            self.0.hold(tenant, &permission, org, Uuid::from_u128(user), HolderKind::Person);
        }
    }
}

/// Qua module `notifications` thật: người của A có trong hộp thư, bằng tiếng của họ; người của B không có gì; ai tắt loại này thì thôi nhận.
#[tokio::test]
async fn gui_that_dung_chi_nhanh_va_tat_duoc() {
    TestDatabase::run(async |test| {
        let holders = kit::Holders::default();
        let world = World::extended(test, |builder| holders.extend(builder)).await;
        let a = world.tree.a.as_uuid();
        for (org, user) in [(a, 1), (a, 0xada), (world.tree.b.as_uuid(), 2)] {
            holders.publisher(&world, org, user);
        }
        let app = &world.app;
        let call = async |method: &str, uri: &str, who: &str, language: &str, body: Option<Value>| {
            let method = Method::from_name(method).unwrap();
            let request = app.request(method, &format!("/api/v1/notifications/me{uri}"));
            let mut request = request.token(who).header("accept-language", language);
            if let Some(body) = body {
                request = request.json(body);
            }
            let answer = request.send().await.unwrap();
            assert!(answer.status_code().is_success(), "{}", answer.text());
            answer.json()["data"].clone()
        };
        let off = json!({"items": [{"target": "kind:catalog.products_stopped", "channel": "in_app", "enabled": false}]});
        call("PUT", "/preferences", "ada", "vi", Some(off)).await;
        let other = world.grouped("Khác", &["label-other"]).await;
        for name in ["BiMat1", "BiMat2"] {
            selling_at(&world, a, name, &other).await;
        }
        world.rule(json!({"kind": "ban", "reason": "x"})).await;
        world.go(morning(1, 2) + Duration::from_mins(5));
        world.work().await;
        let inbox = async |who: &str, language: &str| call("GET", "/inbox", who, language, None).await;
        let found = inbox("north", "vi").await;
        assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
        assert_eq!(found[0]["kind"], "catalog.products_stopped");
        assert!(!found.to_string().contains("BiMat"), "{found}");
        assert_eq!(found[0]["title"], "Products taken off sale: 2");
        for who in ["south", "ada"] {
            assert_eq!(inbox(who, "vi").await, json!([]), "{who}");
        }
    })
    .await
    .unwrap();
}

/// Câu tiếng Việt chỉ dùng tham số mà câu tiếng Anh có, và có đủ ba phần: thiếu thì người dùng thấy `{…}`.
#[test]
fn cau_tieng_viet_khop_tham_so() {
    let words: Value = serde_json::from_str(include_str!("../../../locales/vi.json")).unwrap();
    let names = |text: &str| -> std::collections::BTreeSet<String> {
        let parts = text.split('{').skip(1);
        parts.map(|part| part.split('}').next().unwrap().to_owned()).collect()
    };
    for kind in [PRODUCTS_STOPPED, PRODUCTS_AT_RISK] {
        let english = kind.template;
        for (part, text) in
            [("title", english.title), ("body", english.body), ("short", english.short)]
        {
            let vietnamese = words[format!("{}.{part}", kind.key())].as_str().unwrap();
            assert_eq!(names(vietnamese), names(text), "{} {part}", kind.key());
        }
    }
}
