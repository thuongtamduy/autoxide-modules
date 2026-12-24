//! Nâng database có dữ liệu của bản phát hành trước (migration `m0001`–`m0004`) lên bản hiện tại, lùi, rồi nâng lại.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::*;
use crate::forms::SubmissionPhoneRow;
use crate::newsletter::entity::Delivery;

/// Dòng giao thư như bảng lúc `m0003`.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_delivery", scope = tenant)]
struct OldDelivery {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    campaign_id: Uuid,
    list_id: Uuid,
    subscription_id: Uuid,
    subscriber_id: Option<Uuid>,
    email_hash: String,
    status: String,
    due_at: Timestamp,
    created_at: Timestamp,
}

/// Bài gửi như bảng lúc `m0002`.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_form_submission", scope = tenant)]
struct OldSubmission {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    form_id: Uuid,
    form_version: i32,
    status: String,
    answers: String,
    consents: String,
    locale: String,
    content_hash: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    kept_until: Timestamp,
    expires_at: Timestamp,
}

/// Dòng không gửi như bảng lúc `m0003`.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_blocked", scope = tenant)]
struct OldBlocked {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    email: Option<String>,
    email_hash: String,
    reason: String,
    created_at: Timestamp,
}

/// Tài khoản bình luận như bảng lúc `m0004`: còn hai cột về số điện thoại.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_comment_account", scope = tenant)]
struct OldAccount {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    user_id: Uuid,
    phone_verified: bool,
    phone_changed_at: Option<Timestamp>,
    display_name: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[tokio::test]
async fn nang_tu_ban_truoc_giu_du_lieu() {
    let released = ["m0001_base", "m0002_forms", "m0003_newsletter", "m0004_comments"];
    let seed = async |database: &Database| {
        let now = Timestamp::now();
        let org = Uuid::from_u128(1);
        let tenant_id = TenantKey::new(TenantId::from_uuid(org));
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        let submission = |answers: &str| OldSubmission {
            id: Uuid::now_v7(),
            tenant_id,
            org_id: org,
            form_id: Uuid::nil(),
            form_version: 1,
            status: "new".to_owned(),
            answers: answers.to_owned(),
            consents: "[]".to_owned(),
            locale: "vi".to_owned(),
            content_hash: String::new(),
            created_at: now,
            updated_at: now,
            kept_until: now,
            expires_at: now,
        };
        let sent = submission(r#"{"name": "Ada", "phone": "0912 345 678", "n": 3}"#);
        let id = sent.id;
        write.insert(sent).exec().await.unwrap();
        for status in ["claimed", "sent"] {
            let delivery = OldDelivery {
                id: Uuid::now_v7(),
                tenant_id,
                org_id: org,
                campaign_id: Uuid::nil(),
                list_id: Uuid::nil(),
                subscription_id: Uuid::nil(),
                subscriber_id: Some(Uuid::now_v7()),
                email_hash: "x".to_owned(),
                status: status.to_owned(),
                due_at: now,
                created_at: now,
            };
            write.insert(delivery).exec().await.unwrap();
        }
        let account = OldAccount {
            id: Uuid::now_v7(),
            tenant_id,
            user_id: Uuid::from_u128(7),
            phone_verified: true,
            phone_changed_at: Some(now),
            display_name: Some("Lan".to_owned()),
            created_at: now,
            updated_at: now,
        };
        write.insert(account).exec().await.unwrap();
        // `a` từ chối ở một nhánh, `b` ở hai nhánh, `c` ở gốc; `d` là địa chỉ thêm tay.
        for (hash, unit, reason) in [
            ("a", 2, "refused_all"),
            ("b", 2, "refused_all"),
            ("b", 3, "refused_all"),
            ("c", 1, "refused_all"),
            ("d", 2, "manual"),
        ] {
            let blocked = OldBlocked {
                id: Uuid::now_v7(),
                tenant_id,
                org_id: Uuid::from_u128(unit),
                email: Some(format!("{hash}@example.com")),
                email_hash: hash.to_owned(),
                reason: reason.to_owned(),
                created_at: now,
            };
            write.insert(blocked).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        id
    };
    let check = async |database: &Database, submission: &Uuid| {
        let read = autoxide_testkit::all_tenants(database).read();
        let phones: Vec<SubmissionPhoneRow> = read.find().all().await.unwrap();
        // Số trong bài đọc sau, khi có yêu cầu đầu tiên (`subjects.rs`).
        assert_eq!(phones.len(), 1);
        assert_eq!((phones[0].submission_id, phones[0].phone.as_str()), (*submission, ""));
        let mut sent: Vec<Delivery> = read.find().all().await.unwrap();
        sent.sort_by_key(|row| row.id);
        let states: Vec<_> =
            sent.iter().map(|row| (row.status.as_str(), row.reason.as_deref())).collect();
        assert_eq!(states, [("skipped", Some("interrupted")), ("sent", None)]);
        let accounts: Vec<crate::comments::entity::Account> = read.find().all().await.unwrap();
        assert_eq!(accounts[0].display_name.as_deref(), Some("Lan"));
        // `m0006`: khách đã có dữ liệu bản tin thì nhớ là HMAC đang lưu của chính nó.
        assert_eq!((accounts.len(), accounts[0].user_id), (1, Uuid::from_u128(7)));
        let homes: Vec<crate::newsletter::Home> = read.find().all().await.unwrap();
        let homes: Vec<_> =
            homes.iter().map(|row| (row.tenant_id.as_uuid(), row.home_id)).collect();
        assert_eq!(homes, [(Uuid::from_u128(1), Uuid::from_u128(1))]);
        // Mỗi lời từ chối có đúng một dòng ở gốc, dòng thêm chỉ có HMAC.
        let blocked: Vec<OldBlocked> = read.find().all().await.unwrap();
        let mut root: Vec<_> =
            blocked.iter().filter(|row| row.org_id == Uuid::from_u128(1)).collect();
        root.sort_by(|one, other| one.email_hash.cmp(&other.email_hash));
        let root: Vec<_> =
            root.iter().map(|row| (row.email_hash.as_str(), row.email.as_deref())).collect();
        assert_eq!(root, [("a", None), ("b", None), ("c", Some("c@example.com"))]);
        assert_eq!(blocked.len(), 7);
        // ID sinh trong SQL cùng dạng với ID của ứng dụng: tìm được theo khoá.
        for row in &blocked {
            let found = read.find::<OldBlocked>().filter(OldBlocked::ID.eq(row.id)).one().await;
            assert!(found.unwrap().is_some(), "{row:?}");
        }
        // Lùi về bản trước thì người này vẫn còn được xác thực.
        let old: Vec<OldAccount> = read.find().all().await.unwrap();
        assert!(old[0].phone_verified && old[0].phone_changed_at.is_some());
    };
    TestDatabase::run_upgrade(crate::module(), &released, seed, check).await.unwrap();
}
