//! Dữ liệu cá nhân của người đăng ký: xuất, xoá theo email trong phạm vi nút của người gọi (`export_address`, `erase_address`), và
//! phần đăng ký ở `people.rs`, cả khách, chạy cả khi module bị tắt ([`AccountPart`]): theo tài khoản, và theo email khi module `privacy`
//! xử lý yêu cầu của người không có tài khoản.
//!
//! Xoá là xoá hẳn người đăng ký, đăng ký và dòng chờ. Còn giữ, vì luật bắt (NĐ 91/2020/NĐ-CP Điều 11) và để không gửi nhầm cho
//! người vừa yêu cầu xoá: nhật ký đồng ý / từ chối đã bỏ email, và dòng "không gửi" đã bỏ email — cả hai chỉ còn HMAC. Phần giữ
//! lại phải báo cho người đó (Luật 91/2025/QH15 Điều 14 khoản 5): `erase_address` gửi thư báo; xoá qua module `privacy` thì người xử lý
//! yêu cầu báo trong câu trả lời, vì ở đó mới biết còn module nào giữ gì.

use std::sync::Arc;

use autoxide_kernel::access::{Principal, PrincipalSnapshot, ScopedPermission};
use autoxide_kernel::db::{Cond, Queries as _, TenantTx, max};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::Schema;
use autoxide_kernel::privacy::{PeoplePage, Subject};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::address::{AddressKeys, checked};
use super::consent::{ERASED, EVERY_LIST, IMPORTED, Operation, REFUSED, append};
use super::entity::{
    Blocked, Campaign, Consent, Delivery, List, Request, SUBSCRIBED, Subscriber, Subscription,
};
use super::events;
use super::rules::{finish, subscriber_not_found};
use super::scope;
use super::service::{NewsletterService, language, list_names, lock_subscribers, subscriptions_of};
use super::settings::PROOF_KEPT;
use super::texts;
use crate::people::PersonPart;
use crate::permissions::{NEWSLETTER_DELETE, NEWSLETTER_EXPORT};

/// Người hẹn một đợt gửi, đọc từ ảnh chụp quyền lưu ở đợt đó.
fn requester(snapshot: &str) -> Option<Uuid> {
    let snapshot: PrincipalSnapshot = serde_json::from_str(snapshot).ok()?;
    Some(snapshot.restore().user_id())
}

/// Everything the newsletter part keeps about one address.
#[derive(Debug, Default, Serialize, Deserialize, Schema)]
pub(crate) struct AddressData {
    /// The address at each unit that has it, with its subscriptions.
    pub subscribers: Vec<SubscriberData>,
    /// Sign-ups sent from the website and not processed yet.
    pub requests: Vec<RequestData>,
    /// The log of consents and refusals.
    pub consents: Vec<ConsentData>,
    /// Entries of the do-not-send list.
    pub blocked: Vec<BlockedData>,
    /// Newsletter mails sent or waiting to be sent.
    pub deliveries: Vec<DeliveryData>,
}

impl AddressData {
    /// Không giữ gì.
    fn is_empty(&self) -> bool {
        self.subscribers.is_empty()
            && self.requests.is_empty()
            && self.consents.is_empty()
            && self.blocked.is_empty()
            && self.deliveries.is_empty()
    }
}

/// A subscriber.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubscriberData {
    id: Uuid,
    org_id: Uuid,
    #[schema(example = "ada@example.com")]
    email: String,
    name: Option<String>,
    locale: String,
    created_at: Timestamp,
    subscriptions: Vec<SubscriptionData>,
}

/// A subscription.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubscriptionData {
    list_id: Uuid,
    /// `pending`, `subscribed` or `unsubscribed`.
    status: String,
    source: Option<String>,
    requested_at: Option<Timestamp>,
    confirmed_at: Option<Timestamp>,
    unsubscribed_at: Option<Timestamp>,
}

/// A sign-up waiting to be processed.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RequestData {
    id: Uuid,
    name: Option<String>,
    source: Option<String>,
    requested_at: Timestamp,
}

/// An entry of the consent log.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ConsentData {
    id: Uuid,
    /// `null`: every newsletter.
    list_id: Option<Uuid>,
    list_name: String,
    /// `null` once the person asked for their data to be deleted.
    email: Option<String>,
    /// `confirmed`, `imported`, `unsubscribed`, `refusal_acknowledged`, `list_deleted` or `erased`.
    #[schema(example = "confirmed")]
    action: String,
    /// `website`, `import`, `one_click`, `preferences`, `email`, `phone`, `other`, `erasure` or `voided` (the consent stopped
    /// counting: a legal representative was recorded or changed, or the account was locked out).
    #[schema(example = "website")]
    channel: String,
    /// The words the person agreed to.
    consent_text: Option<String>,
    consent_version: Option<i32>,
    /// Where they agreed, or the note of the staff member who recorded it.
    source: Option<String>,
    /// The staff member who recorded it, if any.
    actor_id: Option<Uuid>,
    /// When the person agreed or asked.
    requested_at: Timestamp,
    /// When it took effect here.
    at: Timestamp,
}

impl From<Consent> for ConsentData {
    fn from(row: Consent) -> Self {
        ConsentData {
            id: row.id,
            list_id: (row.list_id != EVERY_LIST).then_some(row.list_id),
            list_name: row.list_name,
            email: row.email,
            action: row.action,
            channel: row.channel,
            consent_text: row.consent_text,
            consent_version: row.consent_version,
            source: row.source,
            actor_id: row.actor_id,
            requested_at: row.requested_at,
            at: row.at,
        }
    }
}

/// An entry of the do-not-send list, in an export.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct BlockedData {
    id: Uuid,
    reason: String,
    note: Option<String>,
    created_at: Timestamp,
}

/// A newsletter mail, in an export.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DeliveryData {
    campaign_id: Uuid,
    list_id: Uuid,
    status: String,
    sent_at: Option<Timestamp>,
}

/// Kết quả xoá theo yêu cầu.
#[derive(Debug)]
pub(crate) struct ErasureOutcome {
    /// Số người đăng ký (mỗi nút một) đã xoá.
    pub erased: usize,
    /// Bằng chứng (không còn email) giữ tới lúc này; `None` khi không giữ gì.
    pub kept_until: Option<Timestamp>,
    /// Nút khác, nơi người gọi không có quyền, còn giữ địa chỉ này.
    pub elsewhere: bool,
    /// Thư báo cho người đó đã vào hàng đợi.
    pub notified: bool,
}

/// Thứ còn giữ về một địa chỉ sau khi xoá, chỉ dưới dạng HMAC.
pub(crate) struct Held {
    /// Bằng chứng đồng ý / từ chối giữ tới lúc này; `None`: không có.
    pub until: Option<Timestamp>,
    /// Còn dòng "không gửi".
    pub blocked: bool,
}

/// Hạn giữ bằng chứng, từ lần đổi cuối.
fn proof_end(last: Vec<(Option<Timestamp>,)>) -> Option<Timestamp> {
    last.first().and_then(|(at,)| *at).and_then(|at| at.checked_add(PROOF_KEPT))
}

/// Phần dữ liệu được chạm: theo quyền của người gọi, hay mọi nút.
#[derive(Default)]
struct Reach {
    subscribers: Option<Cond<Subscriber>>,
    requests: Option<Cond<Request>>,
    consents: Option<Cond<Consent>>,
    blocked: Option<Cond<Blocked>>,
}

impl Reach {
    /// Các nút `principal` có `permission`.
    fn of(principal: &Principal, permission: &ScopedPermission) -> Result<Self, Error> {
        Ok(Reach {
            subscribers: Some(scope::within(principal, permission, Subscriber::ORG_ID)?),
            requests: Some(scope::within(principal, permission, Request::ORG_ID)?),
            consents: Some(scope::within(principal, permission, Consent::ORG_ID)?),
            blocked: Some(scope::within(principal, permission, Blocked::ORG_ID)?),
        })
    }
}

impl NewsletterService {
    /// Mọi thứ đang giữ về `email`, ở các nút người gọi có `engage.newsletter.export`.
    pub(crate) async fn export_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
    ) -> Result<AddressData, Error> {
        let mut problems = Vec::new();
        let email = checked(email, "email", &mut problems).unwrap_or_default();
        finish(problems)?;
        let hashes = AddressKeys::load(&self.secret, tenant).await?.hash(&email)?.all;
        let reach = Reach::of(principal, &NEWSLETTER_EXPORT)?;
        let own = Subscriber::EMAIL.eq(email.clone());
        let addresses = Addresses { emails: vec![email], hashes };
        let data = collect(tenant, own, &addresses, reach).await?;
        // Mọi lần xuất có dữ liệu đều để lại vết, kể cả khi chỉ còn nhật ký, dòng chặn hay dòng chờ.
        let consents: Vec<Uuid> = data.consents.iter().map(|row| row.id).collect();
        let others =
            data.blocked.iter().map(|row| row.id).chain(data.requests.iter().map(|row| row.id));
        let others: Vec<Uuid> = others.collect();
        let people: Vec<Uuid> = data.subscribers.iter().map(|person| person.id).collect();
        self.note_read(tenant, principal, "engage.newsletter_subscriber", &people).await?;
        self.note_read(tenant, principal, "engage.newsletter_consent", &consents).await?;
        self.note_read(tenant, principal, "engage.newsletter_address", &others).await?;
        Ok(data)
    }

    /// Xoá theo yêu cầu của người mang địa chỉ `email`, ở các nút người gọi có `engage.newsletter.delete`; báo cho họ biết phần
    /// còn phải giữ.
    pub(crate) async fn erase_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
    ) -> Result<ErasureOutcome, Error> {
        let mut problems = Vec::new();
        let email = checked(email, "email", &mut problems).unwrap_or_default();
        finish(problems)?;
        let hashes = AddressKeys::load(&self.secret, tenant).await?.hash(&email)?.all;
        let reach = Reach::of(principal, &NEWSLETTER_DELETE)?;
        let transaction = tenant.db().begin_write().await?;
        // Dòng chờ trước, người đăng ký sau: cùng thứ tự khoá với job đăng ký (`signup.rs`).
        let waiting =
            delete_requests(&transaction, vec![email.clone()], reach.requests.clone()).await?;
        let mut find = transaction.find::<Subscriber>().filter(Subscriber::EMAIL.eq(email.clone()));
        if let Some(condition) = reach.subscribers.clone() {
            find = find.filter(condition);
        }
        let found: Vec<(Uuid,)> = find.select((Subscriber::ID,)).all().await?;
        let people = lock_subscribers(&transaction, found.into_iter().map(|(id,)| id)).await?;
        let addresses = Addresses { emails: vec![email.clone()], hashes };
        let actor_id = Some(principal.user_id());
        let kept = reach.consents.clone();
        let changed = erase(&transaction, tenant, &people, &addresses, reach, actor_id).await?;
        // Người đó được báo về cả khách; người gọi chỉ thấy phần ở nút của mình.
        let every = transaction.find::<Consent>().filter(addresses.consents());
        let held = Held {
            until: proof_end(every.select((max(Consent::AT),)).all().await?),
            blocked: transaction.find::<Blocked>().filter(addresses.blocked()).exists().await?,
        };
        let mut proofs = transaction.find::<Consent>().filter(addresses.consents());
        if let Some(condition) = kept {
            proofs = proofs.filter(condition);
        }
        let kept_until = proof_end(proofs.select((max(Consent::AT),)).all().await?);
        let elsewhere = still_known(&transaction, &addresses).await?;
        for person in &people {
            let event = events::Erased { org_id: person.org_id, subscriber_id: person.id };
            let subject = events::subscriber_subject(person.id);
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), subject, &event)
                .await?;
        }
        transaction.commit().await?;
        // Lần này không xoá gì thì không viết thư. Nút khác còn giữ thì cũng chưa: thư nói "đã xoá, không gửi nữa" sẽ là nói sai.
        let removed = !people.is_empty() || changed > 0 || waiting > 0;
        let locale = people.first().map_or("vi", |person| person.locale.as_str());
        let notified =
            removed && !elsewhere && self.tell_erased(tenant, &email, locale, held).await;
        Ok(ErasureOutcome { erased: people.len(), kept_until, elsewhere, notified })
    }

    /// Xoá một người đăng ký theo ID: như [`Self::erase_address`] cho địa chỉ của họ.
    pub(crate) async fn erase_subscriber(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ErasureOutcome, Error> {
        let read = tenant.db().read_latest();
        let person = read
            .find::<Subscriber>()
            .filter(Subscriber::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| subscriber_not_found(id))?;
        let missing = || subscriber_not_found(id);
        scope::read(principal, &read, &NEWSLETTER_DELETE, person.org_id, missing).await?;
        self.erase_address(tenant, principal, &person.email).await
    }

    /// Gửi thư báo đã xoá. Gửi thẳng, không qua job như thư khác, và `private_recipient`: hàng đợi và nhật ký thư không giữ lại đúng
    /// địa chỉ vừa được yêu cầu xoá. Hỏng thì trả `false` để người xử lý yêu cầu báo bằng cách khác.
    async fn tell_erased(
        &self,
        tenant: &TenantContext,
        email: &str,
        locale: &str,
        held: Held,
    ) -> bool {
        let sent = async {
            let now = Timestamp::now();
            let sender = self.sender_or_site(tenant).await?;
            let mail =
                texts::erased(&self.translations, language(locale), email, &sender, now, &held);
            self.mailer.send(tenant, mail.private_recipient()).await
        };
        match sent.await {
            Ok(()) => true,
            Err(error) => {
                tracing::error!(%error, "the newsletter erasure notice could not be queued");
                false
            }
        }
    }
}

/// Điều kiện "dòng của những địa chỉ này": theo HMAC, hay theo email còn lưu (dòng ghi lúc máy chủ dùng khoá khác).
struct Addresses {
    emails: Vec<String>,
    hashes: Vec<String>,
}

impl Addresses {
    fn of(people: &[Subscriber]) -> Self {
        Addresses {
            emails: people.iter().map(|person| person.email.clone()).collect(),
            hashes: people.iter().map(|person| person.email_hash.clone()).collect(),
        }
    }

    fn consents(&self) -> Cond<Consent> {
        Cond::any()
            .with(Consent::EMAIL_HASH.is_in(self.hashes.clone()))
            .with(Consent::EMAIL.is_in(self.emails.iter().cloned().map(Some)))
    }

    fn blocked(&self) -> Cond<Blocked> {
        Cond::any()
            .with(Blocked::EMAIL_HASH.is_in(self.hashes.clone()))
            .with(Blocked::EMAIL.is_in(self.emails.iter().cloned().map(Some)))
    }
}

/// Xoá `people` (đã khoá, theo ID) và bỏ email khỏi mọi thứ còn giữ về `addresses`. Trả số dòng vừa bỏ email.
async fn erase(
    transaction: &TenantTx,
    tenant: &TenantContext,
    people: &[Subscriber],
    addresses: &Addresses,
    reach: Reach,
    actor_id: Option<Uuid>,
) -> Result<u64, Error> {
    let now = Timestamp::now();
    let operation = |action| Operation {
        id: Uuid::now_v7(),
        action,
        channel: "erasure",
        source: None,
        actor_id,
        requested_at: now,
        at: now,
    };
    let rows = subscriptions_of(transaction, people).await?;
    let names = list_names(transaction, rows.iter().map(|row| row.list_id)).await?;
    let mut log = Vec::new();
    let (refused, erased) = (operation(REFUSED), operation(ERASED));
    for person in people {
        let theirs =
            rows.iter().filter(|row| row.subscriber_id == person.id && row.status == SUBSCRIBED);
        for row in theirs {
            let name = names.get(&row.list_id).map_or("", String::as_str);
            let mut line = refused.about(tenant, person, &person.email_hash, row, name);
            line.email = None;
            log.push(line);
        }
        log.push(erased.about_every_list(tenant, person.org_id, None, &person.email_hash));
    }
    append(transaction, log).await?;
    let ids: Vec<Uuid> = people.iter().map(|person| person.id).collect();
    transaction
        .delete::<Subscription>()
        .filter(Subscription::SUBSCRIBER_ID.is_in(ids.clone()))
        .exec()
        .await?;
    transaction
        .update::<Delivery>()
        .set(Delivery::SUBSCRIBER_ID, None)
        .set(Delivery::TOKEN_HASH, None)
        .filter(Delivery::SUBSCRIBER_ID.is_in(ids.iter().copied().map(Some)))
        .exec()
        .await?;
    transaction.delete::<Subscriber>().filter(Subscriber::ID.is_in(ids)).exec().await?;
    // Ghi chú lúc ghi hộ lời từ chối, chỗ website khai là nơi đăng ký: chữ tự do, có thể có tên, số điện thoại hay email. Xoá cùng email.
    // Người được nhập thì nguồn là của cả đợt nhập, và là bằng chứng duy nhất họ đã đồng ý ở đâu: giữ.
    let mut notes = transaction
        .update::<Consent>()
        .set(Consent::SOURCE, None)
        .filter(addresses.consents())
        .filter(Consent::ACTION.ne(IMPORTED.to_owned()));
    let mut named = transaction
        .update::<Consent>()
        .set(Consent::EMAIL, None)
        .filter(addresses.consents())
        .filter(Consent::EMAIL.is_not_null());
    if let Some(condition) = reach.consents {
        notes = notes.filter(condition.clone());
        named = named.filter(condition);
    }
    notes.exec().await?;
    let changed = named.exec().await?;
    let mut blocked = transaction
        .update::<Blocked>()
        .set(Blocked::EMAIL, None)
        .set(Blocked::NOTE, None)
        .filter(addresses.blocked())
        .filter(Blocked::EMAIL.is_not_null());
    if let Some(condition) = reach.blocked {
        blocked = blocked.filter(condition);
    }
    Ok(changed + blocked.exec().await?)
}

/// Dữ liệu bản tin gắn với một tài khoản: địa chỉ đã xác nhận lúc đang đăng nhập, và mọi thứ về địa chỉ đó trong khách.
#[derive(Default)]
pub(crate) struct AccountPart {
    /// Khoá để tra những dòng chỉ còn HMAC của địa chỉ. Module bị tắt thì không có: khi đó chỉ thấy dòng còn email — đủ để xoá, vì dòng
    /// chỉ còn HMAC là phần đã xoá xong.
    pub secret: Option<Arc<SecretKey>>,
}

impl AccountPart {
    /// Điều kiện tìm mọi thứ về `email`.
    async fn addresses(&self, tenant: &TenantContext, email: &str) -> Result<Addresses, Error> {
        let own = Subscriber::EMAIL.eq(email.to_owned());
        let known = tenant.db().read_latest().find::<Subscriber>().filter(own).all().await?;
        let mut addresses = Addresses::of(&known);
        addresses.emails = vec![email.to_owned()];
        if let Some(secret) = &self.secret {
            addresses.hashes.extend(AddressKeys::load(secret, tenant).await?.hash(email)?.all);
        }
        Ok(addresses)
    }
}

#[autoxide_kernel::async_trait]
impl PersonPart for AccountPart {
    fn name(&self) -> &'static str {
        "newsletter"
    }

    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let own = || Subscriber::USER_ID.eq(Some(user_id));
        let people = tenant.db().read().find::<Subscriber>().filter(own()).all().await?;
        let addresses = Addresses::of(&people);
        let same = Subscriber::EMAIL.is_in(addresses.emails.clone());
        let data = collect(tenant, same, &addresses, Reach::default()).await?;
        serde_json::to_value(data).map_err(Error::internal)
    }

    async fn forget(&self, tenant: &TenantContext, user_id: Uuid) -> Result<(), Error> {
        let own = || Subscriber::USER_ID.eq(Some(user_id));
        let known = tenant.db().read_latest().find::<Subscriber>().filter(own()).all().await?;
        let addresses = Addresses::of(&known);
        let transaction = tenant.db().begin_write().await?;
        delete_requests(&transaction, addresses.emails.clone(), None).await?;
        // Danh sách, đợt gửi trước người đăng ký: thứ tự khoá chung (`service.rs`).
        transaction
            .update::<List>()
            .set(List::CREATED_BY, None)
            .filter(List::CREATED_BY.eq(Some(user_id)))
            .exec()
            .await?;
        transaction
            .update::<Campaign>()
            .set(Campaign::CREATED_BY, None)
            .filter(Campaign::CREATED_BY.eq(Some(user_id)))
            .exec()
            .await?;
        // Đợt người này đã hẹn: bỏ ảnh chụp quyền của họ, tới giờ đợt đó báo hỏng thay vì gửi thay người đã xoá.
        transaction
            .update::<Campaign>()
            .set(Campaign::REQUESTED_BY, None)
            .filter(Campaign::REQUESTED_BY.contains_verbatim(&user_id.to_string()))
            .exec()
            .await?;
        // Kể cả đăng ký cùng email ở nút khác, xác nhận lúc chưa đăng nhập: vẫn là hộp thư của người này. Bỏ sót thì nhật ký đồng ý mất
        // email mà thư vẫn đi.
        let same: Vec<(Uuid,)> = transaction
            .find::<Subscriber>()
            .filter(Subscriber::EMAIL.is_in(addresses.emails.clone()))
            .select((Subscriber::ID,))
            .all()
            .await?;
        let people = lock_subscribers(&transaction, same.into_iter().map(|(id,)| id)).await?;
        erase(&transaction, tenant, &people, &addresses, Reach::default(), None).await?;
        transaction
            .update::<Blocked>()
            .set(Blocked::CREATED_BY, None)
            .filter(Blocked::CREATED_BY.eq(Some(user_id)))
            .exec()
            .await?;
        transaction.commit().await
    }

    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let campaigns = || read.find::<Campaign>();
        // Người hẹn gửi có thể không phải người lập đợt, và ID của họ nằm trong ảnh chụp quyền: chỉ các đợt đang chờ gửi mới còn ảnh chụp, nên đọc hết.
        let waiting = campaigns().filter(Campaign::REQUESTED_BY.is_not_null());
        let waiting = waiting.select((Campaign::REQUESTED_BY,)).all().await?;
        let asked = waiting.iter().filter_map(|(snapshot,)| requester(snapshot.as_deref()?));
        Ok(page.merge([
            page.read(read.find::<Subscriber>(), Subscriber::USER_ID).await?,
            page.read(read.find::<List>(), List::CREATED_BY).await?,
            page.read(campaigns(), Campaign::CREATED_BY).await?,
            page.read(read.find::<Blocked>(), Blocked::CREATED_BY).await?,
            asked.collect(),
        ]))
    }

    async fn export_subject(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<Value, Error> {
        // Bản tin không giữ số điện thoại nào.
        let Subject::Email(email) = subject else { return Ok(Value::Null) };
        let addresses = self.addresses(tenant, email).await?;
        let own = Subscriber::EMAIL.eq(email.clone());
        let data = collect(tenant, own, &addresses, Reach::default()).await?;
        if data.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::to_value(data).map_err(Error::internal)
    }

    async fn forget_subject(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        let Subject::Email(email) = subject else { return Ok(()) };
        let addresses = self.addresses(tenant, email).await?;
        let addresses = &addresses;
        tenant.db().write_with_retry(move || erase_everywhere(tenant, addresses)).await
    }
}

/// Xoá mọi thứ về `addresses` ở mọi nút của khách.
async fn erase_everywhere(tenant: &TenantContext, addresses: &Addresses) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    // Dòng chờ trước, người đăng ký sau: thứ tự khoá chung (`service.rs`).
    delete_requests(&transaction, addresses.emails.clone(), None).await?;
    let found: Vec<(Uuid,)> = transaction
        .find::<Subscriber>()
        .filter(Subscriber::EMAIL.is_in(addresses.emails.clone()))
        .select((Subscriber::ID,))
        .all()
        .await?;
    let people = lock_subscribers(&transaction, found.into_iter().map(|(id,)| id)).await?;
    erase(&transaction, tenant, &people, addresses, Reach::default(), None).await?;
    transaction.commit().await
}

async fn delete_requests(
    transaction: &TenantTx,
    emails: Vec<String>,
    reach: Option<Cond<Request>>,
) -> Result<u64, Error> {
    let mut delete = transaction.delete::<Request>().filter(Request::EMAIL.is_in(emails));
    if let Some(condition) = reach {
        delete = delete.filter(condition);
    }
    delete.exec().await
}

/// Còn giữ email của `addresses` ở đâu trong khách không (nút mà người vừa xoá không có quyền).
async fn still_known(transaction: &TenantTx, addresses: &Addresses) -> Result<bool, Error> {
    let emails = addresses.emails.clone();
    let named = Consent::EMAIL.is_in(emails.iter().cloned().map(Some));
    let blocked = Blocked::EMAIL.is_in(emails.iter().cloned().map(Some));
    let people = transaction.find::<Subscriber>().filter(Subscriber::EMAIL.is_in(emails.clone()));
    Ok(people.exists().await?
        || transaction.find::<Request>().filter(Request::EMAIL.is_in(emails)).exists().await?
        || transaction.find::<Consent>().filter(named).exists().await?
        || transaction.find::<Blocked>().filter(blocked).exists().await?)
}

/// Gom mọi thứ về những người thoả `own`, cùng dòng chờ, nhật ký và danh sách không gửi của `addresses`.
async fn collect(
    tenant: &TenantContext,
    own: Cond<Subscriber>,
    addresses: &Addresses,
    reach: Reach,
) -> Result<AddressData, Error> {
    let read = tenant.db().read();
    let mut find = read.find::<Subscriber>().filter(own);
    if let Some(condition) = reach.subscribers {
        find = find.filter(condition);
    }
    let people = find.order_asc(Subscriber::ID).all().await?;
    let ids: Vec<Uuid> = people.iter().map(|person| person.id).collect();
    let rows = read
        .find::<Subscription>()
        .filter(Subscription::SUBSCRIBER_ID.is_in(ids.clone()))
        .order_asc(Subscription::ID)
        .all()
        .await?;
    let mut requests =
        read.find::<Request>().filter(Request::EMAIL.is_in(addresses.emails.iter().cloned()));
    if let Some(condition) = reach.requests {
        requests = requests.filter(condition);
    }
    let requests = requests.order_asc(Request::ID).all().await?;
    let mut consents = read.find::<Consent>().filter(addresses.consents());
    if let Some(condition) = reach.consents {
        consents = consents.filter(condition);
    }
    let mut blocked = read.find::<Blocked>().filter(addresses.blocked());
    if let Some(condition) = reach.blocked {
        blocked = blocked.filter(condition);
    }
    let deliveries = read
        .find::<Delivery>()
        .filter(Delivery::SUBSCRIBER_ID.is_in(ids.into_iter().map(Some)))
        .order_asc(Delivery::ID)
        .all()
        .await?;
    let subscriptions = |person: Uuid| {
        rows.iter()
            .filter(|row| row.subscriber_id == person)
            .map(|row| SubscriptionData {
                list_id: row.list_id,
                status: row.status.clone(),
                source: row.source.clone(),
                requested_at: row.requested_at,
                confirmed_at: row.confirmed_at,
                unsubscribed_at: row.unsubscribed_at,
            })
            .collect()
    };
    Ok(AddressData {
        subscribers: people
            .into_iter()
            .map(|person| SubscriberData {
                subscriptions: subscriptions(person.id),
                id: person.id,
                org_id: person.org_id,
                email: person.email,
                name: person.name,
                locale: person.locale,
                created_at: person.created_at,
            })
            .collect(),
        requests: requests
            .into_iter()
            .map(|row| RequestData {
                id: row.id,
                name: row.name,
                source: row.source,
                requested_at: row.requested_at,
            })
            .collect(),
        consents: consents
            .order_asc(Consent::ID)
            .all()
            .await?
            .into_iter()
            .map(ConsentData::from)
            .collect(),
        blocked: blocked
            .order_asc(Blocked::ID)
            .all()
            .await?
            .into_iter()
            .map(Blocked::shown)
            .map(|row| BlockedData {
                id: row.id,
                reason: row.reason,
                note: row.note,
                created_at: row.created_at,
            })
            .collect(),
        deliveries: deliveries
            .into_iter()
            .map(|row| DeliveryData {
                campaign_id: row.campaign_id,
                list_id: row.list_id,
                status: row.status,
                sent_at: row.sent_at,
            })
            .collect(),
    })
}
