//! Nâng database của bản trước lên `m0009_arrivals`, lùi, rồi nâng lại: dấu trên dòng có sẵn chỉ điền khi có bằng chứng, không suy từ việc thiếu dòng.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::*;
use crate::comments::entity::{Action, Comment};
use crate::newsletter::EarlierKey;
use crate::newsletter::entity::{Campaign, Subscription};

// Các bảng như lúc `m0008`, chỉ những cột bắt buộc.

#[derive(Record, Clone, Debug)]
#[record(table = "engage_comment", scope = tenant)]
struct OldComment {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    entry_id: Uuid,
    author_id: Option<Uuid>,
    author_name: String,
    body: String,
    status: String,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Record, Clone, Debug)]
#[record(table = "engage_comment_account", scope = tenant)]
struct OldAccount {
    id: Uuid,
    tenant_id: TenantKey,
    #[record(primary_key)]
    user_id: Uuid,
    forgotten_at: Option<Timestamp>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_subscription", scope = tenant)]
struct OldSubscription {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    list_id: Uuid,
    subscriber_id: Uuid,
    status: String,
    notice_version: Option<i32>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_campaign", scope = tenant)]
struct OldCampaign {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    list_id: Uuid,
    subject: String,
    body_text: String,
    status: String,
    run: i32,
    audience_ready: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
}

/// Khách chưa từng nhận dữ liệu của ai, và khách đã nhận một nhánh.
const ALONE: Uuid = Uuid::from_u128(1);
const JOINED: Uuid = Uuid::from_u128(2);
/// Khách mở từ lâu, chưa từng nhận dữ liệu của ai.
const OLD: Uuid = Uuid::from_u128(3);

fn key(tenant: Uuid) -> TenantKey {
    TenantKey::new(TenantId::from_uuid(tenant))
}

#[tokio::test]
async fn dau_tren_dong_co_san_chi_dien_khi_co_bang_chung() {
    let released = [
        "m0001_base",
        "m0002_forms",
        "m0003_newsletter",
        "m0004_comments",
        "m0005_core_contracts",
        "m0006_relocation",
        "m0007_shared_keys",
        "m0008_find_and_figures",
    ];
    let seed = async |database: &Database| {
        // Tròn giây: hai database giữ số lẻ khác nhau.
        let now = Timestamp::parse_rfc3339("2026-12-20T03:00:00Z").unwrap();
        let earlier = |hours: i64| now - Duration::from_hours(hours);
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        let mut expected = Vec::new();
        // (người viết, trạng thái, dấu quên, dấu tự xoá)
        for (n, author, status, forgotten, withdrawn) in [
            // Dấu còn trong sổ tài khoản.
            (1, 7, "removed", Some(earlier(3)), None),
            // Sổ đã dọn dấu, nhật ký còn dòng do máy ghi ở bình luận KHÁC của người đó.
            (2, 8, "removed", Some(earlier(2)), None),
            // Không có dòng tài khoản, không có nhật ký: người đang sống ở khách vừa tách.
            (3, 9, "removed", None, None),
            // Tự xoá, chữ còn vì đang có việc.
            (4, 10, "deleted", None, Some(now)),
            // Tự xoá rồi mới bị gỡ.
            (5, 10, "removed", None, Some(earlier(1))),
            // Người đã xoá tài khoản mà bản này còn hiện: lượt quên đang dở, để job làm nốt.
            (6, 7, "published", None, None),
        ] {
            let id = Uuid::from_u128(100 + n);
            let comment = OldComment {
                id,
                tenant_id: key(ALONE),
                org_id: ALONE,
                entry_id: Uuid::nil(),
                author_id: Some(Uuid::from_u128(author)),
                author_name: "Ai đó".to_owned(),
                body: "Chào".to_owned(),
                status: status.to_owned(),
                created_at: earlier(9),
                updated_at: now,
            };
            write.insert(comment).exec().await.unwrap();
            expected.push((id, forgotten, withdrawn));
        }
        for (user, forgotten_at) in [(7, Some(earlier(3))), (10, None)] {
            let account = OldAccount {
                id: Uuid::now_v7(),
                tenant_id: key(ALONE),
                user_id: Uuid::from_u128(user),
                forgotten_at,
                created_at: now,
                updated_at: now,
            };
            write.insert(account).exec().await.unwrap();
        }
        // Khách đã có sổ tài khoản từ trước khi bình luận được viết: người viết không có trong sổ là đã xoá tài khoản, trừ khi khách từng nhận dữ liệu.
        for (n, tenant, forgotten) in [(201, OLD, Some(now)), (202, JOINED, None)] {
            let user_id = Uuid::now_v7();
            let account = OldAccount {
                id: Uuid::now_v7(),
                tenant_id: key(tenant),
                user_id,
                forgotten_at: None,
                created_at: earlier(20),
                updated_at: now,
            };
            write.insert(account).exec().await.unwrap();
            let id = Uuid::from_u128(n);
            let comment = OldComment {
                id,
                tenant_id: key(tenant),
                org_id: tenant,
                entry_id: Uuid::nil(),
                author_id: Some(Uuid::from_u128(11)),
                author_name: "Ai đó".to_owned(),
                body: "Chào".to_owned(),
                status: "removed".to_owned(),
                created_at: earlier(9),
                updated_at: now,
            };
            write.insert(comment).exec().await.unwrap();
            expected.push((id, forgotten, None));
        }
        for (comment, user, kind, at) in
            [(999, 8, "system", earlier(2)), (105, 10, "user", earlier(1))]
        {
            let action = Action {
                id: Uuid::now_v7(),
                tenant_id: key(ALONE),
                org_id: ALONE,
                entry_id: None,
                comment_id: Some(Uuid::from_u128(comment)),
                user_id: Some(Uuid::from_u128(user)),
                actor_id: None,
                actor_kind: kind.to_owned(),
                action: "deleted_by_author".to_owned(),
                from_status: None,
                to_status: None,
                reason: None,
                basis: None,
                created_at: at,
            };
            write.insert(action).exec().await.unwrap();
        }

        for (tenant, home) in [(ALONE, ALONE), (JOINED, JOINED), (JOINED, ALONE)] {
            write
                .insert(EarlierKey { tenant_id: key(tenant), home_id: home })
                .exec()
                .await
                .unwrap();
        }
        let (mut notices, mut campaigns) = (Vec::new(), Vec::new());
        for (tenant, notice_version) in
            [(ALONE, Some(1)), (ALONE, Some(0)), (ALONE, None), (JOINED, Some(1))]
        {
            let id = Uuid::now_v7();
            let row = OldSubscription {
                id,
                tenant_id: key(tenant),
                org_id: tenant,
                list_id: Uuid::nil(),
                subscriber_id: Uuid::now_v7(),
                status: "pending".to_owned(),
                notice_version,
                created_at: now,
                updated_at: now,
            };
            write.insert(row).exec().await.unwrap();
            notices.push((id, notice_version));
        }
        // Khách đã nhận dữ liệu của nơi khác: không biết ai xếp lượt gửi, nên đợt dừng chờ người xem.
        for (tenant, status, after) in [
            (ALONE, "scheduled", "scheduled"),
            (ALONE, "draft", "draft"),
            (JOINED, "scheduled", "failed"),
        ] {
            let id = Uuid::now_v7();
            let row = OldCampaign {
                id,
                tenant_id: key(tenant),
                org_id: tenant,
                list_id: Uuid::nil(),
                subject: "Tin".to_owned(),
                body_text: "Hàng mới.".to_owned(),
                status: status.to_owned(),
                run: 1,
                audience_ready: false,
                created_at: now,
                updated_at: now,
            };
            write.insert(row).exec().await.unwrap();
            campaigns.push((id, after));
        }
        write.commit().await.unwrap();
        (expected, notices, campaigns)
    };
    type Marks = Vec<(Uuid, Option<Timestamp>, Option<Timestamp>)>;
    type Seeded = (Marks, Vec<(Uuid, Option<i32>)>, Vec<(Uuid, &'static str)>);
    let check = async |database: &Database, seeded: &Seeded| {
        let read = autoxide_testkit::all_tenants(database).read();
        let comments: Vec<Comment> =
            read.find::<Comment>().order_asc(Comment::ID).all().await.unwrap();
        let marks: Marks = comments
            .iter()
            .map(|row| (row.id, row.author_forgotten_at, row.withdrawn_at))
            .collect();
        assert_eq!(marks, seeded.0);
        let subscriptions: Vec<Subscription> =
            read.find::<Subscription>().order_asc(Subscription::ID).all().await.unwrap();
        // Không biết thông báo của mục đích nào thì không bao giờ khớp.
        assert!(subscriptions.iter().all(|row| !row.read_notice("newsletter", 1)));
        let notices: Vec<_> =
            subscriptions.iter().map(|row| (row.id, row.notice_version)).collect();
        assert_eq!(notices, seeded.1);
        let campaigns: Vec<Campaign> =
            read.find::<Campaign>().order_asc(Campaign::ID).all().await.unwrap();
        let campaigns: Vec<_> = campaigns.iter().map(|row| (row.id, row.status.as_str())).collect();
        assert_eq!(campaigns, seeded.2);
    };
    TestDatabase::run_upgrade(crate::module(), &released, seed, check).await.unwrap();
}
