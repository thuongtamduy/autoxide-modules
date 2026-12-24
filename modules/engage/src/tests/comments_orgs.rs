//! Test cách ly của phần bình luận: hai khách không thấy nhau, hai nhánh (website) của một khách không thấy nhau, website
//! chỉ hiện bài của mình, bài chuyển website thì bình luận đi theo, chặn theo nút.

use autoxide_kernel::access::Scope;
use autoxide_kernel::event::{Delivered, EventHandler as _, Outbox};
use autoxide_kernel::privacy::SensitiveReads;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use content::api::Content;
use serde_json::{Value, json};
use uuid::Uuid;

use super::comments::*;
use super::kit::{Nodes, OrgNodes, stale};
use super::*;
use crate::comments::entity::Comment;
use crate::comments::service::Comments;

const MARKER: &str = "dau-hieu-rieng";

const STAFF: [&str; 8] = [
    "content.read",
    "content.write",
    "content.delete",
    "content.publish",
    "engage.comments.read",
    "engage.comments.moderate",
    "engage.comments.manage",
    "engage.comments.delete",
];

#[tokio::test]
async fn khach_khong_thay_binh_luan_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .tenant("a")
            .tenant_dedicated("b")
            .user_in("a", "boss-a", BOSS, &ALL)
            .user_in("b", "boss-b", BOSS, &ALL)
            .user_in("a", "lan-a", LAN, &[])
            .user_in("b", "lan-b", LAN, &[])
            .build()
            .await
            .unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        for who in ["boss-a", "boss-b"] {
            turn_on(&app, who).await;
        }
        let entry = published(&app, "boss-a", "bai", None).await;
        // Cùng id tài khoản ở hai khách là hai người: xác thực ở A không mở B.
        ready(&app, &a, "lan-a", LAN, MARKER).await;
        let other = published(&app, "boss-b", "bai", None).await;
        ok(
            &app,
            "PUT",
            "/engage/public/comments/me",
            "lan-b",
            Some(json!({"display_name": "Lan"})),
        )
        .await;
        let uri = format!("/engage/public/entries/{other}/comments");
        let required = (StatusCode::FORBIDDEN, "engage.comments_verification_required");
        refused(&app, "POST", &uri, "lan-b", Some(json!({"body": "Chào"})), required).await;
        set_phone(&app, &b, LAN, PROVED);
        ok(&app, "POST", &uri, "lan-b", Some(json!({"body": "Chào"}))).await;

        let comment = write(&app, "lan-a", &entry, MARKER).await;
        let decide = format!("/engage/comments/{comment}/moderate");
        ok(&app, "POST", &decide, "boss-a", Some(json!({"verdict": "approve", "reason": MARKER})))
            .await;
        let ask = json!({"source": "self_found", "reason": "other", "note": MARKER});
        let request = format!("/engage/comments/{comment}/takedown-requests");
        let report = id(&ok(&app, "POST", &request, "boss-a", Some(ask)).await);
        let user = Uuid::from_u128(LAN);
        let blocks = format!("/engage/commenters/{user}/blocks");
        let block = id(&ok(&app, "POST", &blocks, "boss-a", Some(json!({"reason": MARKER}))).await);

        let ids = [
            ("id", comment.as_str()),
            ("comment_id", &comment),
            ("entry_id", &entry),
            ("id", &report),
            ("id", &block),
        ]
        .map(|(name, id)| (name, id.to_owned()));
        for who in ["boss-b", "lan-b"] {
            let leaks = autoxide_testkit::leak_check(&app, who, MARKER, &ids).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
        }
        // Ghi cũng không với tới.
        let missing = (StatusCode::NOT_FOUND, "engage.comment_not_found");
        refused(&app, "POST", &decide, "boss-b", Some(json!({"verdict": "reject"})), missing).await;
        refused(&app, "DELETE", &format!("/engage/comments/{comment}"), "boss-b", None, missing)
            .await;
        refused(
            &app,
            "DELETE",
            &format!("/engage/public/comments/{comment}"),
            "lan-b",
            None,
            missing,
        )
        .await;
        let report = format!("/engage/public/comments/{comment}/reports");
        refused(&app, "POST", &report, "lan-b", Some(json!({"reason": "spam"})), missing).await;
        let lift = format!("/engage/comment-blocks/{block}/lift");
        let none = (StatusCode::NOT_FOUND, "engage.comment_block_not_found");
        refused(&app, "POST", &lift, "boss-b", Some(json!({"reason": "x y"})), none).await;
        let close = format!("/engage/comment-threads/{entry}");
        let gone = (StatusCode::NOT_FOUND, "engage.comment_entry_not_found");
        refused(&app, "PUT", &close, "boss-b", Some(json!({"closed": true})), gone).await;
    })
    .await
    .unwrap();
}

/// Service như `Section::start` dựng, để giao event thẳng cho nó.
pub(super) fn service(app: &TestApp) -> Comments {
    Comments::new(
        Outbox::standalone("engage", []),
        app.api::<dyn Content>().unwrap(),
        app.api::<dyn AccountVerification>().unwrap(),
        None,
        Arc::new(SecretKey::new(app.database().clone(), Some(vec![7; 32]))),
        SensitiveReads::standalone(),
    )
}

struct Tree {
    a: Uuid,
    b: Uuid,
}

/// Gốc → A, B. `north` mọi quyền ở A, `south` ở B, `boss` cả khách. Website `bac` → A, `nam` → B.
async fn branches(test: &TestDatabase) -> (TestApp, Tree) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let (a, b) = (org(), org());
    let grants = STAFF.map(|name| (name, Scope::Subtree));
    let app = builder(test)
        .member("north", 21, a, &grants)
        .member("south", 22, b, &grants)
        .user("boss", BOSS, &ALL)
        .user("lan", LAN, &[])
        .user("minh", MINH, &[])
        .build()
        .await
        .unwrap();
    let tenant = app.default_tenant().id();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, tenant).await.unwrap();
    for unit in [a, b] {
        OrgTree::insert(&write, tenant, unit, root, 8).await.unwrap();
    }
    write.commit().await.unwrap();
    turn_on(&app, "boss").await;
    let tree = Tree { a: a.as_uuid(), b: b.as_uuid() };
    let sites = json!({"bac": {"org_id": tree.a}, "nam": {"org_id": tree.b}});
    setting(&app, "boss", "content.sites", &sites.to_string()).await;
    (app, tree)
}

#[tokio::test]
async fn nhanh_khong_thay_va_khong_duyet_duoc_cua_nhau() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let entry = published(&app, "north", "bai-bac", Some(tree.a)).await;
        ready(&app, &app.default_tenant(), "lan", LAN, MARKER).await;
        let comment = write(&app, "lan", &entry, MARKER).await;
        let request = format!("/engage/comments/{comment}/takedown-requests");
        let ask = json!({"source": "self_found", "reason": "other", "note": MARKER});
        let report = id(&ok(&app, "POST", &request, "north", Some(ask)).await);
        let user = Uuid::from_u128(LAN);
        let blocks = format!("/engage/commenters/{user}/blocks");
        let block = ok(&app, "POST", &blocks, "north", Some(json!({"reason": MARKER}))).await;
        assert_eq!(block["org_id"], json!(tree.a), "the only unit they manage");
        // Bài gỡ xuống để endpoint công khai (ai cũng thấy) không lẫn vào phép thử.
        ok(&app, "POST", &format!("/content/entries/{entry}/unpublish"), "north", None).await;
        let ids = [
            ("id", comment.clone()),
            ("comment_id", comment.clone()),
            ("entry_id", entry.clone()),
            ("id", report),
            ("id", id(&block)),
            ("user_id", user.to_string()),
        ];
        let leaks = autoxide_testkit::branch_leak_check(&app, "south", MARKER, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());

        let missing = (StatusCode::NOT_FOUND, "engage.comment_not_found");
        let decide = format!("/engage/comments/{comment}/moderate");
        refused(&app, "POST", &decide, "south", Some(json!({"verdict": "approve"})), missing).await;
        refused(
            &app,
            "POST",
            &request,
            "south",
            Some(json!({"source": "self_found", "reason": "spam"})),
            missing,
        )
        .await;
        refused(&app, "DELETE", &format!("/engage/comments/{comment}"), "south", None, missing)
            .await;
        let unknown = (StatusCode::NOT_FOUND, "engage.commenter_not_found");
        refused(&app, "POST", &blocks, "south", Some(json!({"reason": "x y"})), unknown).await;
        let close = format!("/engage/comment-threads/{entry}");
        let gone = (StatusCode::NOT_FOUND, "engage.comment_entry_not_found");
        refused(&app, "PUT", &close, "south", Some(json!({"closed": true})), gone).await;
        let lift = format!("/engage/comment-blocks/{}/lift", id(&block));
        let none = (StatusCode::NOT_FOUND, "engage.comment_block_not_found");
        refused(&app, "POST", &lift, "south", Some(json!({"reason": "x y"})), none).await;
        // `north` không chặn được ở nút ngoài phạm vi của mình.
        let elsewhere = Some(json!({"reason": "x y", "org_id": tree.b}));
        refused(
            &app,
            "POST",
            &blocks,
            "north",
            elsewhere,
            (StatusCode::FORBIDDEN, "org_out_of_scope"),
        )
        .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn website_chi_hien_bai_cua_minh_va_chan_theo_nut() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let north = published(&app, "north", "bai-bac", Some(tree.a)).await;
        let south = published(&app, "south", "bai-nam", Some(tree.b)).await;
        ready(&app, &app.default_tenant(), "lan", LAN, "Lan").await;
        let comment = write(&app, "lan", &north, "Ở miền Bắc").await;
        moderate(&app, &comment, "approve").await;
        let list = |entry: &str, site: &str| {
            format!("/engage/public/entries/{entry}/comments?site={site}")
        };
        assert_eq!(
            ok(&app, "GET", &list(&north, "bac"), "", None).await.as_array().unwrap().len(),
            1
        );
        let gone = (StatusCode::NOT_FOUND, "engage.comment_entry_not_found");
        refused(&app, "GET", &list(&north, "nam"), "", None, gone).await;
        refused(&app, "POST", &list(&north, "nam"), "lan", Some(json!({"body": "Nhầm"})), gone)
            .await;
        let replies = format!("/engage/public/comments/{comment}/replies?site=nam");
        refused(
            &app,
            "GET",
            &replies,
            "",
            None,
            (StatusCode::NOT_FOUND, "engage.comment_not_found"),
        )
        .await;
        let counts = format!("/engage/public/comments/counts?entry_ids={north},{south}&site=nam");
        let counts = ok(&app, "GET", &counts, "", None).await;
        assert_eq!(counts.as_array().unwrap().len(), 1);
        assert_eq!(counts[0]["entry_id"], json!(south));
        let unknown = (StatusCode::NOT_FOUND, "engage.site_not_found");
        refused(&app, "GET", &list(&north, "la"), "", None, unknown).await;

        // Chặn ở A: chỉ website A. Chặn ở gốc: mọi website.
        let blocks = format!("/engage/commenters/{}/blocks", Uuid::from_u128(LAN));
        ok(&app, "POST", &blocks, "north", Some(json!({"reason": "Quấy rối"}))).await;
        let blocked = (StatusCode::FORBIDDEN, "engage.commenter_blocked");
        let write_at = |entry: &str| format!("/engage/public/entries/{entry}/comments");
        refused(&app, "POST", &write_at(&north), "lan", Some(json!({"body": "Bắc"})), blocked)
            .await;
        ok(&app, "POST", &write_at(&south), "lan", Some(json!({"body": "Nam"}))).await;
        ok(&app, "POST", &blocks, "boss", Some(json!({"reason": "Cả khách"}))).await;
        refused(&app, "POST", &write_at(&south), "lan", Some(json!({"body": "Nam nữa"})), blocked)
            .await;
    })
    .await
    .unwrap();
}

/// Bài chuyển sang website khác: bình luận, việc và nhật ký đi theo; bài bị xoá: luồng đóng, hẹn xoá. Event tới hai lần hay
/// của bài không có bình luận đều vô hại.
#[tokio::test]
async fn binh_luan_di_theo_bai() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let entry = published(&app, "north", "bai", Some(tree.a)).await;
        ready(&app, &app.default_tenant(), "lan", LAN, "Lan").await;
        let comment = write(&app, "lan", &entry, "Đi theo bài").await;
        let service = service(&app);
        let deliver = async |name: &'static str, entry: &str| {
            let event = Delivered::new(app.default_tenant(), "content", name, Value::Null)
                .subject(Some(format!("content.entry:{entry}")));
            service.handle(&event).await.unwrap();
        };
        let move_to = json!({"org_id": tree.b});
        ok(&app, "POST", &format!("/content/entries/{entry}/transfer"), "boss", Some(move_to))
            .await;
        for _ in 0..2 {
            deliver("content.entry_transferred", &entry).await;
        }
        let one = format!("/engage/comments/{comment}");
        let missing = (StatusCode::NOT_FOUND, "engage.comment_not_found");
        refused(&app, "GET", &one, "north", None, missing).await;
        assert_eq!(ok(&app, "GET", &one, "south", None).await["org_id"], json!(tree.b));
        let log = ok(&app, "GET", "/engage/comment-actions", "south", None).await;
        assert_eq!(log.as_array().unwrap().len(), 1);

        ok(&app, "DELETE", &format!("/content/entries/{entry}"), "boss", None).await;
        for _ in 0..2 {
            deliver("content.entry_deleted", &entry).await;
        }
        deliver("content.entry_deleted", &Uuid::now_v7().to_string()).await;
        let threads = ok(&app, "GET", "/engage/comment-threads", "south", None).await;
        assert_eq!(
            (&threads[0]["closed"], &threads[0]["entry_deleted"]),
            (&json!(true), &json!(true))
        );
        let kept: Comment = row(&app, &comment).await.unwrap();
        assert!(kept.purge_at.is_some());
    })
    .await
    .unwrap();
}

/// Nút khoá báo đúng `org_frozen` cả khi quyền đọc đòi xác nhận lại đăng nhập.
#[tokio::test]
async fn nut_khoa_bao_org_frozen_ca_khi_quyen_doc_doi_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let entry = published(&app, "north", "bai", Some(tree.a)).await;
        let a = OrgId::from_uuid(tree.a);
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, app.default_tenant().id(), a, false).await.unwrap();
        write.commit().await.unwrap();
        app.users().set("north", stale(21, &STAFF, a, "engage.comments.read"));
        let asked = (StatusCode::UNAUTHORIZED, "step_up_required");
        refused(&app, "GET", "/engage/comments", "north", None, asked).await;
        let uri = format!("/engage/comment-threads/{entry}");
        let frozen = (StatusCode::FORBIDDEN, "org_frozen");
        refused(&app, "PUT", &uri, "north", Some(json!({"closed": true})), frozen).await;
    })
    .await
    .unwrap();
}

/// Nút (website) đang khoá: không nhận bình luận mới, nhưng người duyệt vẫn ghi yêu cầu, gỡ và chặn được đúng hạn luật.
#[tokio::test]
async fn nut_dang_khoa_van_go_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let entry = published(&app, "north", "bai", Some(tree.a)).await;
        ready(&app, &app.default_tenant(), "lan", LAN, "Lan").await;
        let comment = write(&app, "lan", &entry, "Vi phạm").await;
        let decide = format!("/engage/comments/{comment}/moderate");
        ok(&app, "POST", &decide, "north", Some(json!({"verdict": "approve"}))).await;

        let tenant = app.default_tenant().id();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, tenant, OrgId::from_uuid(tree.a), false).await.unwrap();
        write.commit().await.unwrap();

        let uri = format!("/engage/public/entries/{entry}/comments");
        let frozen = (StatusCode::FORBIDDEN, "org_frozen");
        refused(&app, "POST", &uri, "lan", Some(json!({"body": "Thêm nữa"})), frozen).await;
        assert_eq!(shown(&app, &entry).await.len(), 1);
        let ask = json!({"source": "authority", "reason": "illegal", "reference": "CV 1"});
        let request = format!("/engage/comments/{comment}/takedown-requests");
        ok(&app, "POST", &request, "north", Some(ask)).await;
        let down = json!({"verdict": "take_down", "basis": "CV 1"});
        ok(&app, "POST", &decide, "north", Some(down)).await;
        assert!(shown(&app, &entry).await.is_empty());
        let blocks = format!("/engage/commenters/{}/blocks", Uuid::from_u128(LAN));
        ok(&app, "POST", &blocks, "north", Some(json!({"days": 7, "reason": "CV 1"}))).await;
        // Phạm vi vẫn được kiểm.
        let missing = (StatusCode::NOT_FOUND, "engage.comment_not_found");
        refused(&app, "POST", &decide, "south", Some(json!({"verdict": "approve"})), missing).await;
    })
    .await
    .unwrap();
}

/// Website không gửi `site` mà khách vào bằng tên miền của một chi nhánh: chỉ thấy bình luận của bài website đó hiện.
#[tokio::test]
async fn ten_mien_cua_chi_nhanh_la_website_cua_chi_nhanh() {
    TestDatabase::run(async |test| {
        let a = OrgId::from_uuid(Uuid::now_v7());
        let mut boss = ALL.to_vec();
        boss.push("kernel.domains.manage");
        let app = builder(test)
            .provide::<dyn OrgNodes>(Arc::new(Nodes))
            .domain("default", "www.test")
            .domain("default", "a.test")
            .user("boss", BOSS, &boss)
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant().id();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant).await.unwrap();
        OrgTree::insert(&write, tenant, a, root, 8).await.unwrap();
        let b = OrgId::from_uuid(Uuid::now_v7());
        OrgTree::insert(&write, tenant, b, root, 8).await.unwrap();
        write.commit().await.unwrap();
        turn_on(&app, "boss").await;
        let domains = ok(&app, "GET", "/kernel/domains", "boss", None).await;
        let row = domains.as_array().unwrap().iter().find(|row| row["domain"] == "a.test").unwrap();
        let uri = format!("/kernel/domains/{}", id(row));
        ok(&app, "PATCH", &uri, "boss", Some(json!({"org_id": a.as_uuid()}))).await;

        let of_a = published(&app, "boss", "bai-a", Some(a.as_uuid())).await;
        let of_b = published(&app, "boss", "bai-b", Some(b.as_uuid())).await;
        let status = async |host: &str, entry: &str| {
            let uri = format!("/api/v1/engage/public/entries/{entry}/comments");
            app.get(&uri).host(host).send().await.unwrap().status_code()
        };
        assert_eq!(status("a.test", &of_a).await, StatusCode::OK);
        assert_eq!(status("a.test", &of_b).await, StatusCode::NOT_FOUND);
        assert_eq!(status("www.test", &of_b).await, StatusCode::OK, "tên miền chung: cả khách");
    })
    .await
    .unwrap();
}
