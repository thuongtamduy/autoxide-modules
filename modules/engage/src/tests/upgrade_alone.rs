//! Nâng database của bản trước (`m0009`) lên `m0010_tenants_stand_alone`, lùi, rồi nâng lại: dòng còn mang dấu của khách khác được chốt về phía an toàn (không
//! thư nào tự đi, không lệnh chặn nào mất), dòng của chính khách thì không đổi.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::Timestamp;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::comments::entity::{Account, Block};
use crate::newsletter::entity::{Blocked, Campaign, Request, Subscription};

// Các bảng như lúc `m0009`, chỉ những cột cần cho bài test.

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
    run_tenant_id: Option<Uuid>,
    requested_by: Option<String>,
    audience_ready: bool,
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
    notice_tenant_id: Option<Uuid>,
    notice_purpose: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_blocked", scope = tenant)]
struct OldBlocked {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    set_at_org_id: Uuid,
    email: Option<String>,
    email_hash: String,
    reason: String,
    note: Option<String>,
    created_by: Option<Uuid>,
    created_at: Timestamp,
}

const HERE: Uuid = Uuid::from_u128(0xa1);
const ELSEWHERE: Uuid = Uuid::from_u128(0xb2);
const PURPOSE: &str = "newsletter";

const STOPPED: Option<&str> = Some("engage.newsletter_tenant_changed");
/// Trạng thái, khách xếp lượt gửi.
type Before = (&'static str, Option<Uuid>);
/// Trạng thái, lý do.
type After = (&'static str, Option<&'static str>);
const CAMPAIGNS: [(Before, After); 6] = [
    (("scheduled", Some(HERE)), ("scheduled", None)),
    (("sending", Some(HERE)), ("sending", None)),
    (("scheduled", Some(ELSEWHERE)), ("failed", STOPPED)),
    (("sending", Some(ELSEWHERE)), ("paused", STOPPED)),
    (("sending", None), ("paused", STOPPED)),
    (("done", Some(ELSEWHERE)), ("done", None)),
];

fn id(n: usize) -> Uuid {
    Uuid::from_u128(0x1000 + n as u128)
}

#[tokio::test]
async fn dau_cua_khach_khac_duoc_chot_ve_phia_an_toan() {
    let released = [
        "m0001_base",
        "m0002_forms",
        "m0003_newsletter",
        "m0004_comments",
        "m0005_core_contracts",
        "m0006_relocation",
        "m0007_shared_keys",
        "m0008_find_and_figures",
        "m0009_arrivals",
    ];
    let seed = async |database: &Database| {
        // Tròn giây: hai database giữ số lẻ khác nhau.
        let now = Timestamp::parse_rfc3339("2026-12-20T03:00:00Z").unwrap();
        let tenant_id = TenantKey::new(TenantId::from_uuid(HERE));
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        for (n, ((status, run_tenant_id), _)) in CAMPAIGNS.into_iter().enumerate() {
            let campaign = OldCampaign {
                id: id(n),
                tenant_id,
                org_id: HERE,
                list_id: HERE,
                subject: "Tin".to_owned(),
                body_text: "Hàng mới.".to_owned(),
                status: status.to_owned(),
                run: 1,
                run_tenant_id,
                requested_by: Some("{}".to_owned()),
                audience_ready: false,
                created_at: now,
                updated_at: now,
            };
            write.insert(campaign).exec().await.unwrap();
        }
        for (n, reader) in [HERE, ELSEWHERE].into_iter().enumerate() {
            let subscription = OldSubscription {
                id: id(n),
                tenant_id,
                org_id: HERE,
                list_id: HERE,
                subscriber_id: id(n),
                status: "pending".to_owned(),
                notice_version: Some(1),
                notice_tenant_id: Some(reader),
                notice_purpose: Some(PURPOSE.to_owned()),
                created_at: now,
                updated_at: now,
            };
            write.insert(subscription).exec().await.unwrap();
        }
        // Dòng chờ: đọc thông báo của khách này, của khách khác, và không đọc thông báo nào.
        let notice = |tenant: Uuid| json!({"version": 1, "purpose": PURPOSE, "tenant_id": tenant});
        let notices = [notice(HERE), notice(ELSEWHERE), json!(null)];
        for (n, notice) in notices.into_iter().enumerate() {
            let agreed = json!([{"list_id": HERE, "consent_version": 1, "consent_text": "Đồng ý.",
                "notice_version": null, "notice": notice}]);
            let request = Request {
                id: id(n),
                tenant_id,
                org_id: HERE,
                email: "ada@example.com".to_owned(),
                name: None,
                locale: "vi".to_owned(),
                source: None,
                lists: agreed.to_string(),
                counted: false,
                requested_at: now,
            };
            write.insert(request).exec().await.unwrap();
        }
        // `x`: dòng của mình và hai bản chép; `y`: hai bản chép từ hai nút; `z`: một bản chép.
        for (n, (hash, set_at)) in
            [("x", HERE), ("x", ELSEWHERE), ("y", ELSEWHERE), ("y", id(99)), ("z", ELSEWHERE)]
                .into_iter()
                .enumerate()
        {
            let blocked = OldBlocked {
                id: id(n),
                tenant_id,
                org_id: HERE,
                set_at_org_id: set_at,
                email: Some(format!("{hash}@example.com")),
                email_hash: hash.to_owned(),
                reason: "manual".to_owned(),
                note: Some("Gọi điện".to_owned()),
                created_by: Some(id(50)),
                created_at: now,
            };
            write.insert(blocked).exec().await.unwrap();
        }
        // Lệnh chặn vô thời hạn mang ngày kết thúc: người thứ nhất còn tài khoản, người thứ hai đã xoá, người thứ ba bị chặn có hạn.
        for (n, (forgotten, until)) in
            [(None, None), (Some(now), None), (None, Some(now))].into_iter().enumerate()
        {
            let account = Account {
                id: id(n),
                tenant_id,
                user_id: id(n),
                display_name: None,
                approved_name: None,
                forgotten_at: forgotten,
                created_at: now,
                updated_at: now,
            };
            write.insert(account).exec().await.unwrap();
            let block = Block {
                id: id(n),
                tenant_id,
                org_id: HERE,
                user_id: id(n),
                starts_at: now,
                until,
                reason: "Quấy rối".to_owned(),
                by_authority: false,
                created_by: None,
                lifted_at: None,
                lifted_by: None,
                lift_reason: None,
                ended_at: Some(now),
                created_at: now,
            };
            write.insert(block).exec().await.unwrap();
        }
        write.commit().await.unwrap();
    };
    let check = async |database: &Database, (): &()| {
        let read = autoxide_testkit::all_tenants(database).read();
        let campaigns: Vec<Campaign> =
            read.find::<Campaign>().order_asc(Campaign::ID).all().await.unwrap();
        for (row, (_, (status, code))) in campaigns.iter().zip(CAMPAIGNS) {
            assert_eq!((row.status.as_str(), row.error_code.as_deref()), (status, code));
            assert_eq!(row.requested_by.is_none(), code.is_some(), "{row:?}");
        }
        assert_eq!(campaigns.len(), CAMPAIGNS.len());

        let subscriptions: Vec<Subscription> =
            read.find::<Subscription>().order_asc(Subscription::ID).all().await.unwrap();
        let matching: Vec<_> =
            subscriptions.iter().map(|row| row.read_notice(PURPOSE, 1)).collect();
        assert_eq!(matching, [true, false]);
        // Còn dấu là họ đồng ý qua một mục đích: khách không nối mục đích nào thì cũng không gửi cho họ.
        assert!(subscriptions.iter().all(|row| row.notice_version.is_some()));

        let requests: Vec<Request> =
            read.find::<Request>().order_asc(Request::ID).all().await.unwrap();
        assert_eq!(requests.iter().map(|row| row.id).collect::<Vec<_>>(), [id(0), id(2)]);

        let blocked: Vec<Blocked> =
            read.find::<Blocked>().order_asc(Blocked::ID).all().await.unwrap();
        let blocked: Vec<_> = blocked
            .iter()
            .map(|row| {
                let bare = row.email.is_none() && row.note.is_none() && row.created_by.is_none();
                (row.email_hash.as_str(), bare)
            })
            .collect();
        assert_eq!(blocked, [("x", false), ("y", true), ("z", true)]);

        let blocks: Vec<Block> = read.find::<Block>().order_asc(Block::ID).all().await.unwrap();
        let ended: Vec<_> = blocks.iter().map(|row| row.ended_at.is_some()).collect();
        assert_eq!(ended, [false, true, true]);
    };
    TestDatabase::run_upgrade(crate::module(), &released, seed, check).await.unwrap();
}
