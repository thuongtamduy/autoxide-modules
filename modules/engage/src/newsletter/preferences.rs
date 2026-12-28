//! Trang lựa chọn: người nhận mở từ link trong thư, xem mình đang nhận gì, bỏ từng danh sách hay từ chối tất cả.
//!
//! Token nằm trong thư, mà thư có thể được chuyển tiếp: trang chỉ hiện email đã che, và đăng ký THÊM danh sách từ đây vẫn đi qua
//! thư xác nhận như đăng ký ở website. Token cũng nói là khách nào: website gọi API ở địa chỉ chung không cần header khách.

use std::net::IpAddr;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::privacy::{CurrentNotice, mask_email};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;

use super::address::AddressKeys;
use super::entity::{List, SUBSCRIBED, Subscriber, Subscription};
use super::leave::Refusal;
use super::rules::{finish, link_invalid};
use super::service::{NewsletterService, lock_subscribers, subscriptions_of};
use super::signup::{Accepted, Choice, count_network};

/// Một danh sách trên trang lựa chọn.
#[derive(Debug)]
pub(crate) struct Preference {
    pub list: List,
    pub subscribed: bool,
}

/// Trang lựa chọn của một người.
#[derive(Debug)]
pub(crate) struct Preferences {
    pub masked_email: String,
    pub lists: Vec<Preference>,
    /// Thông báo quyền riêng tư phải đọc trước khi thêm danh sách.
    pub notice: Option<CurrentNotice>,
}

/// Thay đổi gửi từ trang lựa chọn.
#[derive(Debug, Default)]
pub(crate) struct PreferenceChanges {
    /// Khoá các danh sách muốn bỏ.
    pub leave: Vec<String>,
    /// Danh sách muốn thêm.
    pub join: Vec<Choice>,
    /// Phiên bản thông báo quyền riêng tư đã hiện cạnh các danh sách muốn thêm.
    pub notice_version: Option<i32>,
    pub refuse_everything: bool,
}

impl NewsletterService {
    pub(crate) async fn preferences(
        &self,
        request: Option<&TenantContext>,
        token: &str,
    ) -> Result<Preferences, Error> {
        let (tenant, raw) = self.open_link(request, token).await?.ok_or_else(link_invalid)?;
        let (person, _) = self.person_of(&tenant, raw).await?;
        self.preferences_of(&tenant, &person).await
    }

    /// Bỏ danh sách làm TRƯỚC và luôn có hiệu lực; việc thêm hỏng (đang tắt, câu đồng ý đã đổi, khách đang chỉ đọc) thì chỉ việc thêm bị
    /// từ chối.
    pub(crate) async fn change_preferences(
        &self,
        request: Option<&TenantContext>,
        ip: Option<IpAddr>,
        token: &str,
        changes: PreferenceChanges,
    ) -> Result<Preferences, Error> {
        let (tenant, raw) = self.open_link(request, token).await?.ok_or_else(link_invalid)?;
        let tenant = &tenant;
        let (person, sent_at) = self.person_of(tenant, raw).await?;
        if changes.refuse_everything || !changes.leave.is_empty() {
            let hashes = AddressKeys::load(&self.secret, tenant).await?.hash(&person.email)?;
            let sender = self.sender_or_site(tenant).await?;
            let refusal = Refusal::by_reader(&person.email, hashes, "preferences", &sender);
            let (person, refusal, changes) = (&person, &refusal, &changes);
            tenant
                .db()
                .write_with_retry(|| self.leave_by_choice(tenant, person, refusal, changes))
                .await?;
        }
        if changes.refuse_everything {
            self.refuse_at_sender(tenant, &person, token, sent_at).await?;
        }
        if !changes.join.is_empty() {
            if changes.refuse_everything {
                return Err(Error::validation(vec![FieldError::new(
                    "subscribe",
                    "conflict",
                    "cannot add a list while refusing every newsletter",
                )]));
            }
            // Route này chạy cả khi khách chỉ đọc vì việc BỎ; phần thêm thì không.
            self.directory.ensure_writable(tenant).await?;
            self.takes_signups(tenant).await?;
            count_network(tenant, ip).await?;
            let mut problems = Vec::new();
            let joining = self.agreed_lists(tenant, &changes.join, &mut problems).await?;
            let notice_version =
                self.read_notice(tenant, changes.notice_version, &mut problems).await?;
            finish(problems)?;
            let accepted = Accepted {
                email: person.email.clone(),
                name: None,
                locale: person.locale.clone(),
                source: Some("preferences".to_owned()),
                notice_version,
            };
            self.queue_signup(tenant, accepted, &joining, None).await?;
        }
        self.preferences_of(tenant, &person).await
    }

    /// `person` (ở khách `here`) vừa từ chối mọi bản tin từ lá thư `token`, gửi lúc `sent_at`. Khách của họ có thể đã tách khỏi khách
    /// gửi lá thư đó từ lúc ấy: lời từ chối là với NGƯỜI GỬI (NĐ 91/2020/NĐ-CP Điều 20), nên ghi cả ở đó. Khách `here` đã ghi xong; lỗi ở
    /// đây là "chưa trọn", gửi lại thì làm nốt.
    async fn refuse_at_sender(
        &self,
        here: &TenantContext,
        person: &Subscriber,
        token: &str,
        sent_at: Timestamp,
    ) -> Result<(), Error> {
        let (others, mut complete) = self.also_sender(here, token, sent_at).await;
        for (tenant, sent) in &others {
            // Mỗi khách có thể ở một database: một database hỏng không được chặn lời từ chối ở các khách sau.
            complete = complete.and(self.refuse_in(tenant, person, *sent).await);
        }
        // Còn khách chưa ghi được: người đó bấm lại sau, những khách đã ghi thì không ghi thêm gì.
        complete
    }

    /// `sent`: thư họ trả lời là do khách `tenant` gửi.
    async fn refuse_in(
        &self,
        tenant: &TenantContext,
        person: &Subscriber,
        sent: bool,
    ) -> Result<(), Error> {
        let everything = &PreferenceChanges { refuse_everything: true, ..Default::default() };
        let hashes = AddressKeys::load(&self.secret, tenant).await?.hash(&person.email)?;
        let sender = self.sender_or_site(tenant).await?;
        let refusal = Refusal::by_reader(&person.email, hashes, "preferences", &sender);
        let refusal = &Refusal { answers_our_mail: sent, ..refusal };
        tenant
            .db()
            .write_with_retry(|| self.leave_by_choice(tenant, person, refusal, everything))
            .await
    }

    async fn leave_by_choice(
        &self,
        tenant: &TenantContext,
        person: &Subscriber,
        refusal: &Refusal,
        changes: &PreferenceChanges,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        if changes.refuse_everything {
            // Mọi nút của khách, không chỉ nút của lá thư: "từ chối mọi quảng cáo" là của cả người gửi (NĐ 91/2020 Điều 20).
            let people = self.lock_people(&transaction, &person.email, None).await?;
            self.refuse_everything(&transaction, tenant, &people, None, refusal, |_| true).await?;
        } else {
            let people = lock_subscribers(&transaction, [person.id]).await?;
            let Some(person) = people.first() else { return Err(link_invalid()) };
            let unwanted = transaction
                .find::<List>()
                .filter(List::ORG_ID.eq(person.org_id))
                .filter(List::KEY.is_in(changes.leave.iter().cloned()))
                .all()
                .await?;
            let mut rows = subscriptions_of(&transaction, &people).await?;
            rows.retain(|row| unwanted.iter().any(|list| list.id == row.list_id));
            if self.leave(&transaction, tenant, person, rows, refusal).await? > 0 {
                self.acknowledge(&transaction, tenant, refusal).await?;
            }
        }
        transaction.commit().await
    }

    /// Người nhận lá thư mang token có phần thô `raw`, và lúc gửi lá thư đó.
    async fn person_of(
        &self,
        tenant: &TenantContext,
        raw: &str,
    ) -> Result<(Subscriber, Timestamp), Error> {
        let delivery = self.delivery_of(tenant, raw).await?.ok_or_else(link_invalid)?;
        let id = delivery.subscriber_id.ok_or_else(link_invalid)?;
        let read = tenant.db().read_latest();
        let person = read.find::<Subscriber>().filter(Subscriber::ID.eq(id)).one().await?;
        Ok((person.ok_or_else(link_invalid)?, delivery.sent_at.unwrap_or(delivery.created_at)))
    }

    /// Danh sách công khai ở nút của `person`, và danh sách họ đang nhận dù không công khai. Số danh sách mỗi nút có trần.
    async fn preferences_of(
        &self,
        tenant: &TenantContext,
        person: &Subscriber,
    ) -> Result<Preferences, Error> {
        let read = tenant.db().read_latest();
        let lists = read
            .find::<List>()
            .filter(List::ORG_ID.eq(person.org_id))
            .order_asc(List::ID)
            .all()
            .await?;
        let rows = read
            .find::<Subscription>()
            .filter(Subscription::SUBSCRIBER_ID.eq(person.id))
            .filter(Subscription::STATUS.eq(SUBSCRIBED.to_owned()))
            .all()
            .await?;
        let lists = lists
            .into_iter()
            .map(|list| {
                let subscribed = rows.iter().any(|row| row.list_id == list.id);
                Preference { list, subscribed }
            })
            .filter(|preference| preference.list.public || preference.subscribed)
            .collect();
        let notice = self.shown_notice(tenant).await?;
        Ok(Preferences { masked_email: mask_email(&person.email), lists, notice })
    }
}
