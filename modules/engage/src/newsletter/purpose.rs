//! Nối bản tin với một mục đích trong sổ đồng ý chung của module `privacy` (cài đặt `engage.newsletter_purpose`, khách tự chọn).
//!
//! Sổ của module này (`consent.rs`) vẫn luôn ghi: nó giữ chữ đồng ý của TỪNG danh sách và các mốc giờ mà NĐ 91/2020/NĐ-CP đòi. Khi
//! khách đặt mục đích thì thêm ba điều:
//!
//! - Form đăng ký hiện thêm thông báo quyền riêng tư đang dùng của mục đích; bấm xác nhận trong thư là đồng ý với đúng phiên bản đó.
//! - Ngay trước mỗi thư hỏi lại [`SubjectConsents::has_subject_consent`] theo ĐỊA CHỈ: rút đồng ý, đòi hạn chế xử lý, mục đích bị tắt hay
//!   thông báo đổi phải xin lại đều dừng thư ngay.
//! - Người có tài khoản rút đồng ý hay phản đối ở trang tài khoản thì `privacy` ghi cho TÀI KHOẢN, là chủ thể khác với địa chỉ: nghe hai
//!   event của nó ([`AccountRefusal`]) và coi như từ chối mọi bản tin, với địa chỉ đã nối vào tài khoản đó.
//! - Core VÔ HIỆU đồng ý của tài khoản (người đại diện được ghi hay đổi, tài khoản bị khoá vì có thể đã bị chiếm): không ai từ chối gì, nhưng đồng ý của
//!   địa chỉ cũng do người đó đưa ra dưới tình trạng cũ, nên dừng thư và rút nó luôn. Muốn nhận lại thì đăng ký và xác nhận lại.
//! - Từ chối mọi bản tin ở đây cũng rút đồng ý ở sổ chung ([`WithdrawConsent`]). Vì vậy thư không cần kèm `withdrawal_token`: link lựa
//!   chọn và nút huỷ của thư đã làm đúng việc đó, và làm được cả khi khách không nối mục đích nào.
//!
//! Chặt có chủ ý: đã đặt mục đích thì người chưa có trong sổ chung (đăng ký từ trước, hay được nhập) không nhận thư tới khi tự đăng ký
//! lại, và không nhập danh sách được — không ai được đồng ý thay với thông báo mà người đó chưa đọc.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{Job, JobContext, JobHandler, JobRegistration};
use autoxide_kernel::privacy::{ConsentChannel, CurrentNotice, Subject, SubjectConsent};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::address::AddressKeys;
use super::consent::CONFIRMED;
use super::entity::{Consent, Subscriber, Subscription};
use super::leave::{Refusal, VOIDED};
use super::service::NewsletterService;

/// Mục đích khách đã chọn, đang dùng được.
#[derive(Debug, Clone)]
pub(crate) struct Purpose {
    pub key: String,
    pub notice: CurrentNotice,
}

/// Thông báo quyền riêng tư người đăng ký đã đọc. Số phiên bản chỉ có nghĩa cùng với mục đích và khách của nó.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct NoticeRead {
    pub version: i32,
    pub purpose: String,
    pub tenant_id: Uuid,
}

/// Rút đồng ý ở sổ chung cho lần từ chối `operation_id`. Chỉ mang ID: hàng đợi job không giữ email.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct WithdrawConsent {
    pub operation_id: Uuid,
}

impl Job for WithdrawConsent {
    const KIND: &'static str = "engage.withdraw_newsletter_consent";
}

impl NewsletterService {
    /// Mục đích của khách; `None` khi khách không nối. Đặt rồi mà không dùng được (đã tắt, chưa có thông báo, không dựa trên đồng ý,
    /// máy chủ không có module `privacy`) thì 409: không lặng lẽ gửi như thể không cần đồng ý.
    pub(super) async fn purpose(&self, tenant: &TenantContext) -> Result<Option<Purpose>, Error> {
        let Some(key) = self.settings.purpose(tenant).await? else { return Ok(None) };
        let Some(consents) = &self.consents else { return Err(unusable(&key)) };
        match consents.current_notice(tenant, &key).await {
            Ok(notice) if notice.needs_consent => Ok(Some(Purpose { key, notice })),
            Ok(_) => Err(unusable(&key)),
            Err(error) if error.code() == "privacy.purpose_not_found" => Err(unusable(&key)),
            Err(error) => Err(error),
        }
    }

    /// Thông báo để website hiện cạnh ô đăng ký. Mục đích hỏng thì `None`: trang lựa chọn, nơi người ta từ chối, không được hỏng theo.
    pub(crate) async fn shown_notice(
        &self,
        tenant: &TenantContext,
    ) -> Result<Option<CurrentNotice>, Error> {
        match self.purpose(tenant).await {
            Ok(purpose) => Ok(purpose.map(|purpose| purpose.notice)),
            Err(error) if error.code() == UNUSABLE => {
                tracing::warn!(tenant = %tenant.id(), "the newsletter purpose of a tenant is not usable");
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Khách có đặt mục đích mà mục đích đó không nhận đồng ý được không.
    pub(super) async fn purpose_is_broken(&self, tenant: &TenantContext) -> Result<bool, Error> {
        match self.purpose(tenant).await {
            Ok(_) => Ok(false),
            Err(error) if error.code() == UNUSABLE => Ok(true),
            Err(error) => Err(error),
        }
    }

    /// Phiên bản thông báo người đăng ký đã đọc phải là bản đang dùng. Trả thông báo đó để lưu cùng đăng ký.
    pub(super) async fn read_notice(
        &self,
        tenant: &TenantContext,
        read: Option<i32>,
        problems: &mut Vec<FieldError>,
    ) -> Result<Option<NoticeRead>, Error> {
        let Some(purpose) = self.purpose(tenant).await? else { return Ok(None) };
        let current = purpose.notice.version;
        match read {
            Some(version) if version == current => {}
            Some(_) => problems.push(FieldError::new(
                "notice_version",
                "outdated",
                "is not the current version of the privacy notice: show the new text and ask again",
            )),
            None => problems.push(FieldError::new(
                "notice_version",
                "required",
                "is required: show the privacy notice of the lists and send its version",
            )),
        }
        let tenant_id = tenant.id().as_uuid();
        Ok(Some(NoticeRead { version: current, purpose: purpose.key, tenant_id }))
    }

    /// Ghi đồng ý vào sổ chung khi người đăng ký bấm link xác nhận (băm `hash`), TRƯỚC khi đăng ký có hiệu lực: chết giữa chừng thì bấm
    /// lại là làm nốt. Link của đăng ký đã xác nhận rồi thì không ghi lại: người đó có thể vừa rút đồng ý ở nơi khác.
    pub(super) async fn grant_consent(
        &self,
        tenant: &TenantContext,
        hash: &str,
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let waiting = read
            .find::<Subscription>()
            .filter(Subscription::CONFIRM_HASH.eq(Some(hash.to_owned())))
            .filter(Subscription::CONFIRM_EXPIRES_AT.gt(Some(Timestamp::now())))
            .order_asc(Subscription::ID)
            .all()
            .await?;
        let Some(row) = waiting.into_iter().find(Subscription::awaits_answer) else {
            return Ok(());
        };
        // Route này chạy cả khi khách chỉ đọc (cùng nhóm với các route từ chối), nhưng đồng ý mới thì không nhận, như `privacy` của core.
        self.directory.ensure_writable(tenant).await?;
        let (Some(purpose), Some(consents)) = (self.purpose(tenant).await?, &self.consents) else {
            return Ok(());
        };
        // Đăng ký từ trước khi khách nối (hay đổi) mục đích, hay từ một khách khác, hay thông báo đã đổi trong lúc chờ: người đó chưa đọc bản đang dùng.
        if !row.read_notice(tenant.id().as_uuid(), &purpose.key, purpose.notice.version) {
            return Err(notice_changed());
        }
        let find = read.find::<Subscriber>().filter(Subscriber::ID.eq(row.subscriber_id));
        let Some(person) = find.one().await? else { return Ok(()) };
        let answer =
            SubjectConsent::grant(purpose.key, purpose.notice.version, ConsentChannel::Email)
                .evidence(format!("newsletter confirmation mail, subscription {}", row.id));
        let subject = Subject::Email(person.email);
        match consents.record_subject_consent(tenant, &subject, answer).await {
            // `false`: đồng ý chưa đủ (trẻ em còn thiếu người giám hộ). Đăng ký vẫn ghi; lúc gửi hỏi lại nên chưa thư nào đi.
            Ok(_) => Ok(()),
            Err(error) if error.code() == "privacy.notice_outdated" => Err(notice_changed()),
            Err(error) => Err(error),
        }
    }

    /// Sổ chung có cho gửi bản tin tới `email` ngay lúc này không.
    pub(super) async fn may_receive(
        &self,
        tenant: &TenantContext,
        purpose: &str,
        email: &str,
    ) -> Result<bool, Error> {
        let Some(consents) = &self.consents else { return Ok(false) };
        consents.has_subject_consent(tenant, &Subject::Email(email.to_owned()), purpose).await
    }

    /// Chạy job [`WithdrawConsent`]. Chạy lại vô hại: rút một đồng ý đã rút không đổi gì.
    async fn withdraw_consent(
        &self,
        tenant: &TenantContext,
        operation_id: Uuid,
    ) -> Result<(), Error> {
        let (Some(key), Some(consents)) = (self.settings.purpose(tenant).await?, &self.consents)
        else {
            return Ok(());
        };
        let refused: Vec<Consent> = tenant
            .db()
            .read_latest()
            .find::<Consent>()
            .filter(Consent::OPERATION_ID.eq(operation_id))
            .filter(Consent::EMAIL.is_not_null())
            .order_asc(Consent::ID)
            .all()
            .await?;
        // Không còn email: dữ liệu của người đó đã được xoá trong lúc chờ, cả ở sổ chung.
        let found = refused.into_iter().find_map(|row| Some((row.email?, row.at, row.channel)));
        let Some((email, at, channel)) = found else { return Ok(()) };
        // Job chạy trễ mà người đó đã đăng ký và xác nhận lại: đồng ý mới thắng lời từ chối cũ.
        if self.confirmed_since(tenant, &email, at).await? {
            return Ok(());
        }
        let answer = SubjectConsent::withdraw(key, ConsentChannel::Other).evidence(
            match channel == VOIDED {
                true => format!("account consent voided, newsletter operation {operation_id}"),
                false => format!("newsletter refusal {operation_id}"),
            },
        );
        match consents.record_subject_consent(tenant, &Subject::Email(email), answer).await {
            Ok(_) => Ok(()),
            // Mục đích không còn hay không dựa trên đồng ý: không có gì để rút, và bản tin cũng không gửi được nữa.
            Err(error)
                if ["privacy.purpose_not_found", "privacy.consent_not_basis"]
                    .contains(&error.code()) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Chính chủ địa chỉ có xác nhận một đăng ký nào sau `at` không.
    async fn confirmed_since(
        &self,
        tenant: &TenantContext,
        email: &str,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let read = tenant.db().read_latest();
        read.find::<Consent>()
            .filter(Consent::EMAIL.eq(Some(email.to_owned())))
            .filter(Consent::ACTION.eq(CONFIRMED.to_owned()))
            .filter(Consent::AT.gt(at))
            .exists()
            .await
    }

    /// Đồng ý của tài khoản `user` với mục đích `purpose` (`None`: mọi mục đích) hết hiệu lực lúc `at`, vì `why`: mọi địa chỉ đã nối vào tài khoản rời
    /// mọi bản tin. Event giao lại, hay giao trễ sau khi họ đã đăng ký lại, thì không đổi gì.
    async fn end_account(
        &self,
        tenant: &TenantContext,
        Ended { user, purpose, why }: Ended,
        at: Timestamp,
    ) -> Result<(), Error> {
        if purpose.is_some() && purpose != self.settings.purpose(tenant).await? {
            return Ok(());
        }
        let read = tenant.db().read_latest();
        let linked: Vec<(String,)> = read
            .find::<Subscriber>()
            .filter(Subscriber::USER_ID.eq(Some(user)))
            .select((Subscriber::EMAIL,))
            .all()
            .await?;
        let emails: BTreeSet<String> = linked.into_iter().map(|(email,)| email).collect();
        for email in emails {
            if self.confirmed_since(tenant, &email, at).await? {
                continue;
            }
            let hashes = AddressKeys::load(&self.secret, tenant).await?.hash(&email)?;
            let sender = self.sender_or_site(tenant).await?;
            let refusal = match why {
                Why::Refused => Refusal::by_reader(&email, hashes, "other", &sender),
                Why::Voided => Refusal::voided(&email, hashes, &sender, at),
            };
            let refusal = &refusal;
            tenant.db().write_with_retry(|| self.end_address(tenant, refusal, why)).await?;
        }
        Ok(())
    }

    async fn end_address(
        &self,
        tenant: &TenantContext,
        refusal: &Refusal,
        why: Why,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let people = self.lock_people(&transaction, &refusal.email, None).await?;
        match why {
            Why::Refused => {
                let all = |_: &Subscriber| true;
                self.refuse_everything(&transaction, tenant, &people, None, refusal, all).await?;
            }
            Why::Voided => self.lapse(&transaction, tenant, &people, refusal).await?,
        }
        transaction.commit().await
    }
}

/// Event của module `privacy`: một người trả lời (đồng ý hay rút) một mục đích.
pub(crate) const CONSENT_RECORDED: &str = "privacy.consent_recorded";
/// Event của module `privacy`: một người đòi hạn chế, hay phản đối, việc xử lý dữ liệu cho một mục đích.
pub(crate) const PROCESSING_RESTRICTED: &str = "privacy.processing_restricted";

/// Nghe hai event trên. Module `privacy` có thể không có trong máy chủ: đăng ký nghe kiểu `optional`.
pub(crate) struct AccountRefusal(pub Arc<NewsletterService>);

#[autoxide_kernel::async_trait]
impl EventHandler for AccountRefusal {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(ended) = ended_by_account(event) else { return Ok(()) };
        self.0.end_account(&event.tenant, ended, event.occurred_at).await
    }
}

/// Vì sao đồng ý của một tài khoản thôi hiệu lực.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// Người đó rút, hay phản đối.
    Refused,
    /// Core vô hiệu nó.
    Voided,
}

/// Đồng ý của tài khoản `user` với mục đích `purpose` (`None`: mọi mục đích) thôi hiệu lực.
struct Ended {
    user: Uuid,
    purpose: Option<String>,
    why: Why,
}

/// `None` khi event là chuyện khác, hay sau nó đồng ý vẫn còn tính.
fn ended_by_account(event: &Delivered) -> Option<Ended> {
    let restricted = event.name == PROCESSING_RESTRICTED;
    let about = if restricted { &event.payload } else { event.payload.get("after")? };
    let mut why = Why::Refused;
    if !restricted {
        // `consent_remains`: chỉ một bên (người đó, hay người đại diện) thôi đồng ý, đồng ý của bên kia vẫn còn tính. Event cũ không có trường này: mọi lần
        // rút đều là rút hẳn. `autoxide_privacy::api::withdrawal` cũng tính vậy, nhưng chưa thuộc phần ổn định của core.
        let remains = about.get("consent_remains").and_then(|remains| remains.as_bool());
        if remains.unwrap_or(false) || about.get("granted")?.as_bool()? {
            return None;
        }
        if about.get("channel").and_then(|channel| channel.as_str()) == Some(VOIDED) {
            why = Why::Voided;
        }
    }
    let user = about.get("user_id")?.as_str()?.parse().ok()?;
    let purpose = about.get("purpose_key")?;
    Some(Ended { user, purpose: purpose.as_str().map(str::to_owned), why })
}

const UNUSABLE: &str = "engage.newsletter_purpose_unusable";

fn unusable(key: &str) -> Error {
    Error::conflict(
        "engage.newsletter_purpose_unusable",
        "The purpose `{purpose}` of the tenant setting `engage.newsletter_purpose` cannot take consent: it does not exist, is turned off, has no published notice, or does not rest on consent.",
    )
    .with_param("purpose", key)
}

fn notice_changed() -> Error {
    Error::conflict(
        "engage.newsletter_notice_changed",
        "The privacy notice changed after you subscribed. Read the new one and subscribe again.",
    )
}

/// Danh sách nhập từ nơi khác không dùng được khi bản tin nối với một mục đích của `privacy`.
pub(super) fn import_needs_consent() -> Error {
    Error::conflict(
        "engage.newsletter_import_needs_consent",
        "People cannot be imported while the tenant setting `engage.newsletter_purpose` is set: each reader has to agree to the privacy notice themselves.",
    )
}

/// Chạy job [`WithdrawConsent`].
pub(crate) struct WithdrawConsentJob(Arc<NewsletterService>);

impl WithdrawConsentJob {
    pub(crate) fn registration(service: Arc<NewsletterService>) -> JobRegistration {
        // Rút đồng ý phải làm được bất cứ lúc nào, kể cả khi gói của khách đang chỉ đọc (Luật 91/2025/QH15 Điều 10).
        JobRegistration::new(WithdrawConsent::KIND, Arc::new(WithdrawConsentJob(service)))
            .allowed_while_read_only()
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for WithdrawConsentJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Job luôn được xếp cho một khách; không có khách là dữ liệu lạ: bỏ qua, không thử lại mãi.
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let input: WithdrawConsent =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.withdraw_consent(tenant, input.operation_id).await
    }
}
