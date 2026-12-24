//! Báo hàng bị ngừng bán, sắp ngừng: gộp, không trùng, đúng nút, và gửi thật qua module `notifications`.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::{Date, Duration};
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_notifications::api::{Notification, Notifier, Recipient};
use autoxide_testkit::{TestDatabase, http::Method};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::readiness::entity::{STOPPED, SaleIssue, WAITING, WARNED};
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

/// Các nút một thông báo nói tới.
fn units(notice: &Notification) -> Vec<Uuid> {
    let Recipient::HoldersAcross(to) = &notice.recipient else { panic!("{notice:?}") };
    assert_eq!(to.permission, "catalog.publish");
    assert!(to.inherited && !to.below && !to.members, "đúng người được mở bán ở nút đó");
    to.units.iter().map(|share| share.unit).collect()
}

/// Tham số và link trong tin của người với tới đúng các nút `reached`.
fn seen(notice: &Notification, reached: &[Uuid]) -> (Value, String) {
    let (params, link) = FakeNotifier::content_for(notice, reached).unwrap();
    (params, link.unwrap())
}

/// (loại, nút, số hàng của nút đó) đã gửi, theo thứ tự.
fn told(notifier: &FakeNotifier) -> Vec<(String, Uuid, i64)> {
    let mut told = Vec::new();
    for one in notifier.sent() {
        for unit in units(&one) {
            let count = seen(&one, &[unit]).0["count"].as_i64().unwrap();
            told.push((one.kind.clone(), unit, count));
        }
    }
    told
}

/// Cấm bán làm ngừng hàng của hai nút: MỘT thông báo, mỗi người thấy tổng của đúng các nút họ với tới, không tên hàng; chạy lại, ngày sau không
/// báo lại.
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
        let sent = notifier.sent();
        assert_eq!(sent.len(), 1);
        assert!(!format!("{sent:?}").contains("BiMat"), "{sent:?}");
        for (reached, count) in [(vec![a], 5), (vec![b], 1), (vec![a, b], 6)] {
            let (params, link) = seen(&sent[0], &reached);
            assert_eq!((&params["count"], &params["banned"]), (&json!(count), &json!(count)));
            let of_one = |unit: &Uuid| format!("/catalog/sale-issues?state=stopped&org_id={unit}");
            let all = "/catalog/sale-issues?state=stopped".to_owned();
            assert_eq!(link, if let [only] = &reached[..] { of_one(only) } else { all });
        }
        // Phần chung của thông báo ai cũng nhận: không nói gì về một nút nào.
        assert_eq!(sent[0].params, json!({}));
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
        assert_eq!(notifier.calls().len(), 1, "không gọi lại lần nào");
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
        let (first, _) = seen(&notifier.sent()[0], &[root]);
        assert_eq!((&first["stop_on"], &first["expired"]), (&json!("2027-04-11"), &json!(1)));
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
        assert_eq!(seen(&notifier.sent()[1], &[root]).0["banned"], 1);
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
    waiting_until(world, units, each, STOPPED, "2027-02-01").await;
}

async fn waiting_until(world: &World, units: &[Uuid], each: usize, state: &str, stop_on: &str) {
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
                state: state.to_owned(),
                stop_on: stop_on.parse::<Date>().unwrap(),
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

/// Bao nhiêu nút cũng một thông báo. Sắp ngừng thì mỗi ngày ngừng một thông báo, vì ngày của nút này không được nói cho người của nút khác; hơn 10
/// ngày thì phần sau hẹn giờ kế, để giới hạn 20 thông báo mỗi giờ của core không bỏ mất cái nào.
#[tokio::test]
async fn nhieu_nut_mot_thong_bao_nhieu_ngay_thi_gian_ra() {
    TestDatabase::run(async |test| {
        let (world, notifier) = world(test).await;
        let shops: Vec<Uuid> = (0..23).map(|_| Uuid::now_v7()).collect();
        let write =
            autoxide_testkit::all_tenants(world.app.database()).begin_write().await.unwrap();
        for shop in &shops {
            let (tenant, shop) = (world.app.default_tenant().id(), OrgId::from_uuid(*shop));
            OrgTree::insert(&write, tenant, shop, world.tree.root, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        // Nút đã bị xoá: phần của nó bị bỏ, không kéo hỏng cả lần gửi.
        waiting(&world, &[Uuid::now_v7()], 1).await;
        waiting(&world, &shops, 2).await;
        let (notices, tenant) = (Notices::installed(), world.app.default_tenant());
        notices.announce(&tenant).await.unwrap();
        world.work().await;
        let sent = notifier.sent();
        assert_eq!((sent.len(), units(&sent[0]).len()), (1, 23));
        assert_eq!(seen(&sent[0], &shops).0["count"], 46);

        notifier.clear();
        for (at, shop) in shops.iter().enumerate() {
            // Nút 0 và 1 cùng ngày; nút đầu còn một ngày muộn hơn, chỉ ngày sớm nhất được nói tới.
            let day = |at: usize| format!("2027-02-{:02}", at.max(1) + 1);
            waiting_until(&world, &[*shop], 1, WARNED, &day(at)).await;
        }
        waiting_until(&world, &shops[..1], 1, WARNED, "2027-02-27").await;
        notices.announce(&tenant).await.unwrap();
        // Giờ đầu còn chín suất: thông báo "đã ngừng" ở trên đã dùng một.
        for (hour, wanted) in [(0, 9), (1, 19), (2, 22), (3, 22)] {
            world.go(morning(1, 2) + Duration::from_mins(62 * hour));
            world.work().await;
            assert_eq!(notifier.sent().len(), wanted, "giờ {hour}");
        }
        let sent = notifier.sent();
        let mut two = units(&sent[0]);
        two.sort_unstable();
        assert_eq!(two, shops[..2]);
        assert_eq!(seen(&sent[0], &shops[..1]).0["count"], 2);
        assert_eq!(seen(&sent[0], &shops[..2]).0["stop_on"], "2027-02-02");
        assert_eq!(units(&sent[21]), shops[22..]);
    })
    .await
    .unwrap();
}

/// Nhiều lượt báo rải trong một giờ (thôi dùng từng giấy tờ một): tính chung, quá mức thì hẹn giờ kế, không cái nào bị core bỏ.
#[tokio::test]
async fn nhieu_luot_trong_mot_gio_dung_chung_muc() {
    TestDatabase::run(async |test| {
        let (world, notifier) = world(test).await;
        let shop = [world.tree.a.as_uuid()];
        let (notices, tenant) = (Notices::installed(), world.app.default_tenant());
        for minute in 0..24 {
            world.go(morning(1, 2) + Duration::from_mins(minute));
            waiting(&world, &shop, 1).await;
            notices.announce(&tenant).await.unwrap();
            world.work().await;
        }
        assert_eq!(notifier.sent().len(), 10);
        for (minutes, wanted) in [(90, 20), (150, 24)] {
            world.go(morning(1, 2) + Duration::from_mins(minutes));
            world.work().await;
            assert_eq!(notifier.sent().len(), wanted, "phút {minutes}");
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

/// Qua module `notifications` thật: người của A thấy số của A, người giữ cả hai nút thấy MỘT tin có tổng, không ai thấy số của nút mình không với
/// tới; ai tắt loại này thì thôi nhận.
#[tokio::test]
async fn gui_that_dung_chi_nhanh_va_tat_duoc() {
    TestDatabase::run(async |test| {
        let holders = kit::Holders::default();
        let world = World::extended(test, |builder| holders.extend(builder)).await;
        let a = world.tree.a.as_uuid();
        let b = world.tree.b.as_uuid();
        for (org, user) in [(a, 1), (a, 0xada), (b, 0xada), (b, 2), (a, 0xb0b)] {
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
        call("PUT", "/preferences", "bob", "vi", Some(off)).await;
        let other = world.grouped("Khác", &["label-other"]).await;
        for name in ["BiMat1", "BiMat2"] {
            selling_at(&world, a, name, &other).await;
        }
        selling_at(&world, b, "BiMat3", &other).await;
        world.rule(json!({"kind": "ban", "reason": "x"})).await;
        world.go(morning(1, 2) + Duration::from_mins(5));
        world.work().await;
        let inbox = async |who: &str, language: &str| call("GET", "/inbox", who, language, None).await;
        let found = inbox("north", "vi").await;
        assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
        assert_eq!(found[0]["kind"], "catalog.products_stopped");
        assert!(!found.to_string().contains("BiMat"), "{found}");
        for (who, count) in [("north", 2), ("south", 1), ("ada", 3)] {
            let found = inbox(who, "vi").await;
            assert_eq!(found.as_array().unwrap().len(), 1, "{who}: {found}");
            assert_eq!(found[0]["title"], format!("Products taken off sale: {count}"), "{who}");
        }
        assert_eq!(inbox("bob", "vi").await, json!([]));
    })
    .await
    .unwrap();
}

/// Core nhận có hạn số người mỗi lần gửi, tính chung mọi nút: đông hơn thì chia nhỏ, ai cũng nhận được phần của mình.
#[tokio::test]
async fn dong_nguoi_thi_chia_nho() {
    TestDatabase::run(async |test| {
        let holders = kit::Holders::default();
        let world = World::extended(test, |builder| {
            holders.extend(builder).setting("AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS", "1")
        })
        .await;
        let (a, b) = (world.tree.a.as_uuid(), world.tree.b.as_uuid());
        holders.publisher(&world, a, 1);
        holders.publisher(&world, b, 2);
        let other = world.grouped("Khác", &["label-other"]).await;
        selling_at(&world, a, "Hàng A", &other).await;
        selling_at(&world, b, "Hàng B", &other).await;
        world.rule(json!({"kind": "ban", "reason": "x"})).await;
        world.go(morning(1, 2) + Duration::from_mins(5));
        world.work().await;
        for who in ["north", "south"] {
            let inbox = world.app.get("/api/v1/notifications/me/inbox").token(who);
            let found = inbox.send().await.unwrap().json();
            assert_eq!(found["data"].as_array().unwrap().len(), 1, "{who}: {found}");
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
