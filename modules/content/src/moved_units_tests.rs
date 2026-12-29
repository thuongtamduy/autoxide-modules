//! Dời nút trong cây tổ chức (`moved_units.rs`): bài mất chuyên mục, tác giả thì người đăng bài nhận một tin và lọc ra được các bài đó; dời về
//! thì hiện lại. Chạy trên SQLite và PostgreSQL.

use std::sync::Arc;

use autoxide_kernel::access::Scope;
use autoxide_kernel::event::Delivered;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::Timestamp;
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_notifications::api::{Notifier, Recipient};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::moved_units::{OnMoved, UNIT_MOVED};
use crate::org_tests::{ALL, app_with, call, id, made, publish};
use crate::relocation_tests::{draft, put, term};
use crate::schedules_tests::later;

/// Dời nút như module tổ chức của core: đổi cây, rồi event.
async fn move_unit(app: &TestApp, unit: OrgId, from: OrgId, to: OrgId) {
    use autoxide_kernel::event::EventHandler as _;
    let tenant = app.default_tenant();
    let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
    OrgTree::move_subtree(&write, tenant.id(), unit, to, 8).await.unwrap();
    write.commit().await.unwrap();
    let at = |parent: OrgId| json!({"org_id": unit, "parent_id": parent});
    let payload = json!({"before": at(from), "after": at(to)});
    let event = Delivered::new(tenant, "organizations", UNIT_MOVED, payload);
    // Giao hai lần: vẫn một tin.
    OnMoved.handle(&event).await.unwrap();
    OnMoved.handle(&event).await.unwrap();
}

async fn lost(app: &TestApp, who: &str, unit: OrgId) -> Vec<String> {
    let uri = format!("/entries?lost_links=true&org_id={}", unit.as_uuid());
    let (status, page) = call(app, "GET", &uri, who, None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let rows = page["data"].as_array().unwrap();
    let mut slugs: Vec<String> =
        rows.iter().map(|row| row["slug"].as_str().unwrap().to_owned()).collect();
    slugs.sort();
    slugs
}

#[tokio::test]
async fn doi_nut_thi_bao_nguoi_dang_bai() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let mine = notifier.clone();
        let (app, tree) = app_with(test, |builder, _| builder.provide::<dyn Notifier>(mine)).await;
        app.clock().set(Timestamp::from_utc(2031, 5, 1, 8, 0, 0).unwrap());
        later(&app, 0).await;
        // `a1` nằm dưới `a`: bài ở đó dùng thứ của `a`, của gốc và của chính nó.
        let root = OrgId::from_uuid(app.default_tenant().id().as_uuid());
        let mut ids = Vec::new();
        for (org, slug) in [(tree.a, "cua-a"), (tree.a1, "cua-a1"), (root, "cua-goc")] {
            ids.push(term(&app, "boss", org.as_uuid(), "category", slug, None).await);
        }
        let author = json!({"name": "Bếp A", "slug": "bep-a", "org_id": tree.a.as_uuid()});
        let author = id(&made(&app, "/authors", "boss", author).await);
        let post = async |slug: &str, terms: Value, authors: Value| {
            let post = draft(&app, "boss", tree.a1.as_uuid(), "post", slug).await;
            let uri = format!("/entries/{post}");
            put(&app, "boss", &format!("{uri}/terms"), json!({"term_ids": terms})).await;
            put(&app, "boss", &format!("{uri}/authors"), json!({"author_ids": authors})).await;
            publish(&app, "boss", &post).await;
        };
        post("mat-chuyen-muc", json!([ids[0], ids[1]]), json!([])).await;
        post("mat-tac-gia", json!([]), json!([author])).await;
        post("con-du", json!([ids[1], ids[2]]), json!([])).await;
        let sites = json!({"tiem": {"org_id": tree.a1.as_uuid()}}).to_string();
        let set = app.put("/api/v1/kernel/settings/content.sites").token("boss");
        let answer = set.json(json!({"value": sites})).send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
        let shown = async || {
            let uri = "/public/resolve?locale=vi&site=tiem&path=/bai-viet/mat-chuyen-muc";
            let (_, page) = call(&app, "GET", uri, "boss", None).await;
            page["data"]["entry"]["categories"].as_array().unwrap().len()
        };
        assert_eq!((shown().await, lost(&app, "boss", tree.a1).await.len()), (2, 0));

        // Dời nhầm rồi dời về ngay: không ai nhận tin.
        move_unit(&app, tree.a1, tree.a, tree.b).await;
        move_unit(&app, tree.a1, tree.b, tree.a).await;
        later(&app, 15).await;
        assert_eq!(notifier.sent().len(), 0);

        move_unit(&app, tree.a1, tree.a, tree.b).await;
        assert_eq!(shown().await, 1);
        later(&app, 15).await;
        let sent = notifier.sent();
        let [one] = &sent[..] else { panic!("{sent:?}") };
        assert_eq!(one.kind, "content.links_lost");
        let page = format!("/content/entries?lost_links=true&org_id={}", tree.a1.as_uuid());
        assert_eq!(one.link.as_deref(), Some(page.as_str()));
        assert_eq!(one.params, json!({}));
        let Recipient::HoldersAcross(group) = &one.recipient else { panic!("{one:?}") };
        assert_eq!(group.permission, "content.publish");
        let units: Vec<Uuid> = group.units.iter().map(|share| share.unit).collect();
        assert_eq!(units, [tree.a1.as_uuid()]);

        let both = ["mat-chuyen-muc", "mat-tac-gia"];
        for unit in [tree.a1, tree.b, root] {
            assert_eq!(lost(&app, "boss", unit).await, both, "nút đó và các nút dưới");
        }
        assert_eq!(lost(&app, "boss", tree.a).await, Vec::<String>::new());
        // Người chỉ đọc được nhánh cũ không thấy bài của nút đã đi.
        assert_eq!(lost(&app, "north", tree.a1).await, Vec::<String>::new());
        let (status, body) = call(&app, "GET", "/entries?lost_links=true", "boss", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["errors"][0]["field"], "org_id");

        move_unit(&app, tree.a1, tree.b, tree.a).await;
        assert_eq!(
            (shown().await, lost(&app, "boss", root).await.len()),
            (2, 0),
            "dời về: hiện lại"
        );
    })
    .await
    .unwrap();
}

/// Cây: gốc → A → u0..uN; gốc → B. Mỗi nút u có một bài gắn chuyên mục của A. Dời từng... dời cả cụm: các nút u sang B.
async fn many(test: &TestDatabase, units: usize) -> (TestApp, Vec<OrgId>, OrgId) {
    let unit = || OrgId::from_uuid(Uuid::now_v7());
    let (a, b) = (unit(), unit());
    let leaves: Vec<OrgId> = (0..units).map(|_| unit()).collect();
    let last = *leaves.last().unwrap();
    let grants: Vec<_> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
    let app = TestApp::builder(test)
        .user("boss", 4, &ALL)
        .member("last", 5, last, &grants)
        .publish_users()
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.default_tenant().id();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, tenant).await.unwrap();
    for one in [a, b] {
        OrgTree::insert(&write, tenant, one, root, 8).await.unwrap();
    }
    for one in &leaves {
        OrgTree::insert(&write, tenant, *one, a, 8).await.unwrap();
    }
    write.commit().await.unwrap();
    let news = term(&app, "boss", a.as_uuid(), "category", "cua-a", None).await;
    for (at, one) in leaves.iter().enumerate() {
        let post = draft(&app, "boss", one.as_uuid(), "post", &format!("bai-{at}")).await;
        put(&app, "boss", &format!("/entries/{post}/terms"), json!({"term_ids": [news]})).await;
    }
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    for one in &leaves {
        OrgTree::move_subtree(&write, tenant, *one, b, 8).await.unwrap();
    }
    write.commit().await.unwrap();
    (app, leaves, b)
}

/// Người chỉ có quyền ở nút thứ 105: danh sách `lost_links` của nút cha phải có bài của họ.
#[tokio::test]
async fn nhieu_nut_mat_lien_ket() {
    TestDatabase::run(async |test| {
        let (app, leaves, b) = many(test, 105).await;
        let of = async |who: &str, unit: OrgId| {
            let uri =
                format!("/entries?lost_links=true&limit=100&count=true&org_id={}", unit.as_uuid());
            let (status, page) = call(&app, "GET", &uri, who, None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            (page["data"].as_array().unwrap().len(), page["pagination"]["total"].clone())
        };
        let last = *leaves.last().unwrap();
        assert_eq!(of("last", last).await, (1, json!(1)), "đối chứng: hỏi đúng nút");
        let narrow = of("last", b).await;
        let whole = of("boss", b).await;
        assert_eq!(
            (narrow, whole),
            ((1, json!(1)), (100, json!(105))),
            "(người của nút cuối, người của cả khách)"
        );
    })
    .await
    .unwrap();
}
