//! Nhật ký đồng ý / từ chối: bằng chứng ai đồng ý hay từ chối, lúc nào, với câu chữ nào (NĐ 91/2020/NĐ-CP Điều 11; Luật
//! 91/2025/QH15 Điều 9). Chỉ thêm dòng. Giữ [`PROOF_KEPT`](super::settings::PROOF_KEPT) sau lần đổi cuối (`cleanup.rs`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::{Consent, Subscriber, Subscription};
use super::scope;
use super::service::NewsletterService;
use crate::permissions::NEWSLETTER_EXPORT;

/// Việc được ghi.
pub(crate) const CONFIRMED: &str = "confirmed";
pub(crate) const IMPORTED: &str = "imported";
pub(crate) const REFUSED: &str = "unsubscribed";
/// Đã gửi thư báo nhận được yêu cầu từ chối.
pub(crate) const ACKNOWLEDGED: &str = "refusal_acknowledged";
pub(crate) const ERASED: &str = "erased";
/// Danh sách bị xoá lúc người đó đang nhận: mốc cuối của bằng chứng, không phải lời từ chối.
pub(crate) const LIST_DELETED: &str = "list_deleted";

/// Danh sách "mọi danh sách" trong nhật ký.
pub(crate) const EVERY_LIST: Uuid = Uuid::nil();

/// Phần chung của các dòng ghi trong một lần làm.
#[derive(Clone)]
pub(crate) struct Operation<'a> {
    pub id: Uuid,
    pub action: &'static str,
    pub channel: &'a str,
    pub source: Option<&'a str>,
    pub actor_id: Option<Uuid>,
    /// Lúc người đó đồng ý / yêu cầu.
    pub requested_at: Timestamp,
    pub at: Timestamp,
}

impl Operation<'_> {
    /// Dòng nhật ký cho đăng ký `subscription` của `subscriber`.
    pub(crate) fn about(
        &self,
        tenant: &TenantContext,
        subscriber: &Subscriber,
        email_hash: &str,
        subscription: &Subscription,
        list_name: &str,
    ) -> Consent {
        Consent {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: subscription.org_id,
            list_id: subscription.list_id,
            list_name: list_name.to_owned(),
            subscription_id: subscription.id,
            operation_id: self.id,
            email: Some(subscriber.email.clone()),
            email_hash: email_hash.to_owned(),
            action: self.action.to_owned(),
            channel: self.channel.to_owned(),
            consent_text: None,
            consent_version: None,
            source: self.source.map(str::to_owned),
            actor_id: self.actor_id,
            requested_at: self.requested_at,
            at: self.at,
        }
    }

    /// Dòng nhật ký cho "mọi danh sách" ở nút `org`.
    pub(crate) fn about_every_list(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        email: Option<&str>,
        email_hash: &str,
    ) -> Consent {
        // Không gắn với đăng ký nào: `subscription_id` là ID của chính dòng, nên hạn giữ tính riêng cho nó (`cleanup.rs`).
        let id = Uuid::now_v7();
        Consent {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            list_id: EVERY_LIST,
            list_name: String::new(),
            subscription_id: id,
            operation_id: self.id,
            email: email.map(str::to_owned),
            email_hash: email_hash.to_owned(),
            action: self.action.to_owned(),
            channel: self.channel.to_owned(),
            consent_text: None,
            consent_version: None,
            source: self.source.map(str::to_owned),
            actor_id: self.actor_id,
            requested_at: self.requested_at,
            at: self.at,
        }
    }
}

/// Ghi các dòng `rows`. Cùng lần làm, cùng việc, cùng đăng ký thì chỉ một dòng: job chạy lại không ghi trùng.
pub(crate) async fn append(transaction: &TenantTx, rows: Vec<Consent>) -> Result<(), Error> {
    if rows.is_empty() {
        return Ok(());
    }
    transaction
        .insert_many(rows)
        .on_conflict_do_nothing([
            Consent::TENANT_ID.key(),
            Consent::OPERATION_ID.key(),
            Consent::ACTION.key(),
            Consent::SUBSCRIPTION_ID.key(),
        ])
        .exec()
        .await?;
    Ok(())
}

/// Bộ lọc khi tra nhật ký.
#[derive(Debug, Default)]
pub(crate) struct ConsentFilter {
    pub list_id: Option<Uuid>,
}

impl NewsletterService {
    /// Một trang nhật ký trong phạm vi `engage.newsletter.export` của người gọi. Tra một người theo email: `export_address`
    /// (`privacy.rs`), để email không nằm trong địa chỉ request.
    pub(crate) async fn list_consents(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: ConsentFilter,
        page: &PageRequest,
    ) -> Result<Page<Consent>, Error> {
        let scope = scope::within(principal, &NEWSLETTER_EXPORT, Consent::ORG_ID)?;
        let read = tenant.db().read();
        let mut find = read.find::<Consent>().filter(scope);
        if let Some(list_id) = filter.list_id {
            find = find.filter(Consent::LIST_ID.eq(list_id));
        }
        let found = find.page(Consent::ID, page).await?;
        let ids: Vec<Uuid> = found.data.iter().map(|row| row.id).collect();
        self.note_read(tenant, principal, "engage.newsletter_consent", &ids).await?;
        Ok(found)
    }
}
