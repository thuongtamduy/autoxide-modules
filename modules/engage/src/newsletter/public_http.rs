//! Endpoint công khai của bản tin, dưới `/api/v1/engage/public/newsletter/…`: website hiện danh sách, nhận đăng ký, xác nhận,
//! trang lựa chọn và huỷ một chạm. Không cần đăng nhập.
//!
//! `GET` không bao giờ đổi gì: máy quét link của hộp thư mở mọi link trong thư trước người nhận. Xác nhận, huỷ, trang lựa chọn
//! chạy cả khi khách tắt phần bản tin hay đang ở chế độ chỉ đọc: quyền từ chối không được hoãn. Khách lấy từ token trong link, nên các
//! endpoint đó gọi được ở địa chỉ chung của máy chủ mà không cần header khách.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    ClientInfo, NoContent, NoStore, Params, PublicCache, Query, Routes, Schema, State, ValidJson,
    Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::privacy::CurrentNotice;
use autoxide_kernel::response::{Accepted, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OptionalTenant, TenantContext};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::List;
use super::preferences::{PreferenceChanges, Preferences};
use super::service::NewsletterService;
use super::signup::{Choice, Signup};

/// Trần thân request của một lần đăng ký (byte): 20 danh sách, token form và lời giải câu đố.
const BODY_MAX: usize = 32 * 1024;

pub(crate) fn routes(service: Arc<NewsletterService>) -> Routes {
    let links = routes![confirm, get_preferences, change_preferences, unsubscribe]
        .no_store()
        .no_index()
        .allowed_while_read_only();
    // Không `no_store`: core sẽ không giữ câu trả lời cho `Idempotency-Key`, bên gọi có danh tính gửi lại thì nhận lỗi. Câu trả lời của
    // `POST` không bị cache và không chứa gì riêng.
    let signup = routes![subscribe].body_limit(BODY_MAX);
    links.merge(signup).merge(routes![public_lists]).with_state(service)
}

/// Filters of the public lists.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublicListQuery {
    /// Only lists in this language: `vi` or `en`.
    #[param(example = "vi")]
    locale: Option<String>,
    /// Only lists of this unit of the organization tree (website).
    org_id: Option<Uuid>,
    limit: Option<String>,
    cursor: Option<String>,
    order: Option<String>,
}

/// A newsletter list visitors can subscribe to. Every text is plain text: escape it in HTML.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicListResponse {
    #[schema(example = "weekly")]
    key: String,
    #[schema(example = "Weekly news")]
    name: String,
    description: String,
    #[schema(example = "vi")]
    locale: String,
    /// Show exactly this text next to a box that is not ticked in advance.
    #[schema(
        example = "I agree that Shop Example sends me its weekly news by email. I can unsubscribe at any time."
    )]
    consent_text: String,
    /// Send it back when the visitor subscribes.
    #[schema(example = 1)]
    consent_version: i32,
    /// Privacy notice to show too, the same for every list; `null`: none.
    privacy_notice: Option<PrivacyNoticeResponse>,
}

/// The privacy notice the visitor agrees to when they confirm their subscription. Plain text: escape it in HTML.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PrivacyNoticeResponse {
    /// Send it back as `notice_version`.
    #[schema(example = 2)]
    version: i32,
    text: String,
    /// Sensitive personal data is processed: tell the visitor.
    sensitive: bool,
}

impl From<CurrentNotice> for PrivacyNoticeResponse {
    fn from(notice: CurrentNotice) -> Self {
        PrivacyNoticeResponse {
            version: notice.version,
            text: notice.text,
            sensitive: notice.sensitive,
        }
    }
}

impl PublicListResponse {
    fn new(list: List, privacy_notice: Option<PrivacyNoticeResponse>) -> Self {
        PublicListResponse {
            privacy_notice,
            key: list.key,
            name: list.name,
            description: list.description,
            locale: list.locale,
            consent_text: list.consent_text,
            consent_version: list.consent_version,
        }
    }
}

/// List the newsletters visitors can subscribe to
///
/// For the sign-up form of the website. No sign-in needed.
#[endpoint(
    get,
    path = "/public/newsletter/lists",
    public,
    params(PublicListQuery),
    responses(
        (status = 200, description = "One page of lists, newest first unless `order=asc`.", body = Page<PublicListResponse>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn public_lists(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    Query(query): Query<PublicListQuery>,
) -> Result<PublicCache<Page<PublicListResponse>>, Error> {
    let page = PageRequest::try_from(PageQuery::new(query.limit, query.cursor, query.order))?;
    let lists = service.public_lists(&tenant, query.locale, query.org_id, &page).await?;
    let notice = service.shown_notice(&tenant).await?.map(PrivacyNoticeResponse::from);
    Ok(PublicCache::revalidate(lists.map(|list| PublicListResponse::new(list, notice.clone()))))
}

/// One list the visitor ticked.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChoiceRequest {
    #[schema(example = "weekly")]
    key: String,
    /// The visitor ticked the box next to the consent text of this list. Must be `true`; there is no default.
    consent: bool,
    /// The `consent_version` of the text the visitor read.
    #[schema(example = 1)]
    consent_version: i32,
}

impl From<ChoiceRequest> for Choice {
    fn from(input: ChoiceRequest) -> Self {
        Choice { key: input.key, consent: input.consent, consent_version: input.consent_version }
    }
}

/// A newsletter sign-up.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubscribeRequest {
    #[schema(example = "ada@example.com")]
    email: String,
    /// At most 200 characters.
    name: Option<String>,
    /// Language of the mails the person gets from the system: `vi` or `en`; omitted: the language of the first list.
    locale: Option<String>,
    /// 1 to 20 lists of the same website (unit).
    lists: Vec<ChoiceRequest>,
    /// Where on the website, at most 300 characters; kept as part of the proof.
    #[schema(example = "footer")]
    source: Option<String>,
    /// Trap for robots: put this field in the form, hidden from people, and send whatever it holds.
    website: Option<String>,
    /// `privacy_notice.version` of the lists, when they have one.
    #[schema(example = 2)]
    notice_version: Option<i32>,
    /// Token from `GET /api/v1/antispam/token?scope=engage:newsletter`, fetched when the page shows the form. It works for one
    /// sign-up: get a new one before the visitor sends another. Required unless the caller is signed in or uses an API key.
    #[validate(length(max = 4096))]
    #[schema(write_only)]
    form_token: Option<String>,
    /// Solution of the `challenge` that came with the token, when it was not `null`.
    #[validate(length(max = 8192))]
    #[schema(write_only)]
    challenge: Option<String>,
}

/// The sign-up was received.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubscribeResponse {
    /// Always `true`.
    accepted: bool,
}

/// Subscribe to newsletters
///
/// The answer is the same for every address, new or already subscribed: tell the visitor to look for a mail and press the
/// link in it. Nothing is sent to them before that. The consent box of each list must not be ticked in advance.
#[endpoint(
    post,
    path = "/public/newsletter/subscribe",
    public,
    request_body = SubscribeRequest,
    responses(
        (status = 202, description = "Received.", body = Data<SubscribeResponse>),
        (status = 400, description = "The form token is missing, wrong, too old or already used for another sign-up, or the challenge is not solved; code `antispam.token_missing`, `antispam.token_invalid`, `antispam.token_expired`, `engage.form_token_used`, `antispam.challenge_required` or `antispam.challenge_failed`. Get a new token and send again.", body = Problem),
        (status = 403, description = "This website is suspended; code `org_frozen`.", body = Problem),
        (status = 409, description = "The website takes no subscriptions now (`engage.newsletter_disabled`), its confirmation page is not set (`engage.newsletter_confirm_page_missing`), or its privacy purpose cannot take consent (`engage.newsletter_purpose_unusable`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 429, description = "Too many sign-ups from this network; code `engage.too_many_submissions` (`antispam.rate_limited` for a signed-in caller). Wait the seconds in `Retry-After`.", body = Problem),
    )
)]
async fn subscribe(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    ValidJson(input): ValidJson<SubscribeRequest>,
) -> Result<Accepted<SubscribeResponse>, Error> {
    let signup = Signup {
        email: input.email,
        name: input.name,
        locale: input.locale,
        source: input.source,
        lists: input.lists.into_iter().map(Choice::from).collect(),
        notice_version: input.notice_version,
        trap: input.website,
        form_token: input.form_token,
        challenge: input.challenge,
    };
    service.sign_up(&tenant, &client, principal.as_ref(), signup).await?;
    Ok(Accepted(SubscribeResponse { accepted: true }))
}

/// The token of the link in the mail.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmRequest {
    #[schema(write_only)]
    token: String,
}

/// The lists the person now receives.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ConfirmResponse {
    lists: Vec<ConfirmedList>,
}

/// A list just confirmed.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ConfirmedList {
    #[schema(example = "weekly")]
    key: String,
    #[schema(example = "Weekly news")]
    name: String,
}

/// Confirm a newsletter subscription
///
/// Call it when the reader presses the button of your confirmation page, not when the page opens: mail scanners open every
/// link. Sending the same token again gives the same answer. A link works for 7 days. The token names the website: no tenant
/// header is needed.
#[endpoint(
    post,
    path = "/public/newsletter/confirm",
    public,
    request_body = ConfirmRequest,
    responses(
        (status = 200, description = "Confirmed.", body = Data<ConfirmResponse>),
        (status = 403, description = "The website is read-only now and takes no new consent; code `tenant_read_only`. The link keeps working until it is too old.", body = Problem),
        (status = 404, description = "The link is wrong, too old, or no longer valid; code `engage.newsletter_link_invalid`.", body = Problem),
        (status = 409, description = "The privacy notice changed since the person subscribed: they have to subscribe again (`engage.newsletter_notice_changed`), or its purpose cannot take consent now (`engage.newsletter_purpose_unusable`).", body = Problem),
    )
)]
async fn confirm(
    State(service): State<Arc<NewsletterService>>,
    OptionalTenant(tenant): OptionalTenant,
    principal: Option<Principal>,
    ValidJson(input): ValidJson<ConfirmRequest>,
) -> Result<Data<ConfirmResponse>, Error> {
    let lists = service.confirm(tenant.as_ref(), principal.as_ref(), &input.token).await?;
    let lists = lists.into_iter().map(|list| ConfirmedList { key: list.key, name: list.name });
    Ok(Data { data: ConfirmResponse { lists: lists.collect() } })
}

/// The token of the link in a newsletter mail.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
pub(crate) struct TokenQuery {
    /// The token of the link, as received.
    token: String,
}

/// What a person receives.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PreferencesResponse {
    /// Partly hidden: the mail with the link may have been forwarded.
    #[schema(example = "a•••@example.com")]
    email: String,
    lists: Vec<PreferenceResponse>,
}

/// A list on the preferences page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PreferenceResponse {
    #[serde(flatten)]
    list: PublicListResponse,
    subscribed: bool,
}

impl From<Preferences> for PreferencesResponse {
    fn from(preferences: Preferences) -> Self {
        let notice = preferences.notice.map(PrivacyNoticeResponse::from);
        let lists = preferences.lists.into_iter().map(|preference| PreferenceResponse {
            list: PublicListResponse::new(preference.list, notice.clone()),
            subscribed: preference.subscribed,
        });
        PreferencesResponse { email: preferences.masked_email, lists: lists.collect() }
    }
}

/// Changes from the preferences page.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreferencesRequest {
    /// Keys of the lists to stop.
    unsubscribe: Option<Vec<String>>,
    /// Stop every newsletter of this sender, also lists created later.
    unsubscribe_all: Option<bool>,
    /// Lists to add. The person gets a mail to confirm them, as when they subscribe on the website.
    subscribe: Option<Vec<ChoiceRequest>>,
    /// `privacy_notice.version` shown with the lists to add, when they have one.
    notice_version: Option<i32>,
}

/// See what a person receives
///
/// For the preferences page of the website, opened from the link in a newsletter mail.
#[endpoint(
    get,
    path = "/public/newsletter/preferences",
    public,
    params(TokenQuery),
    responses(
        (status = 200, description = "The lists of the website, and which ones the person receives.", body = Data<PreferencesResponse>),
        (status = 404, description = "The link does not work any more; code `engage.newsletter_link_invalid`.", body = Problem),
    )
)]
async fn get_preferences(
    State(service): State<Arc<NewsletterService>>,
    OptionalTenant(tenant): OptionalTenant,
    Query(query): Query<TokenQuery>,
) -> Result<NoStore<Data<PreferencesResponse>>, Error> {
    let preferences = service.preferences(tenant.as_ref(), &query.token).await?;
    Ok(NoStore(Data { data: preferences.into() }))
}

/// Change what a person receives
///
/// Stopping takes effect at once, even when adding a list in the same call is refused, and the person gets one mail that
/// confirms it.
#[endpoint(
    put,
    path = "/public/newsletter/preferences",
    public,
    params(TokenQuery),
    request_body = PreferencesRequest,
    responses(
        (status = 200, description = "What the person receives after the change; a list just added shows up once they confirm it.", body = Data<PreferencesResponse>),
        (status = 403, description = "Lists cannot be added while the website is read-only; code `tenant_read_only`. Stopping still works.", body = Problem),
        (status = 404, description = "The link does not work any more; code `engage.newsletter_link_invalid`.", body = Problem),
        (status = 409, description = "The website takes no new subscriptions now (`engage.newsletter_disabled`, `engage.newsletter_confirm_page_missing`, `engage.newsletter_purpose_unusable`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 429, description = "Too many lists added from this network; code `engage.too_many_submissions`.", body = Problem),
    )
)]
async fn change_preferences(
    State(service): State<Arc<NewsletterService>>,
    OptionalTenant(tenant): OptionalTenant,
    client: ClientInfo,
    Query(query): Query<TokenQuery>,
    ValidJson(input): ValidJson<PreferencesRequest>,
) -> Result<NoStore<Data<PreferencesResponse>>, Error> {
    let join = input.subscribe.unwrap_or_default().into_iter().map(Choice::from);
    let changes = PreferenceChanges {
        leave: input.unsubscribe.unwrap_or_default(),
        join: join.collect(),
        notice_version: input.notice_version,
        refuse_everything: input.unsubscribe_all.unwrap_or(false),
    };
    let preferences =
        service.change_preferences(tenant.as_ref(), client.ip, &query.token, changes).await?;
    Ok(NoStore(Data { data: preferences.into() }))
}

/// Unsubscribe with one click
///
/// Mail apps call it from the `List-Unsubscribe` header (RFC 8058), with the form body `List-Unsubscribe=One-Click`; the
/// website may call it too, with no body. The person leaves the list of that mail at once; calling again changes nothing. The
/// token names the website: no tenant header is needed.
#[endpoint(
    post,
    path = "/public/newsletter/unsubscribe",
    public,
    params(TokenQuery),
    responses(
        (status = 204, description = "Done, or the person had already left."),
        (status = 404, description = "Nothing was done: the link is wrong; code `engage.newsletter_link_invalid`.", body = Problem),
        (status = 503, description = "Nothing was done yet: the data behind the link is with a website that cannot be reached now; try again later. Code `tenant_maintenance`.", body = Problem),
    )
)]
async fn unsubscribe(
    State(service): State<Arc<NewsletterService>>,
    OptionalTenant(tenant): OptionalTenant,
    Query(query): Query<TokenQuery>,
) -> Result<NoContent, Error> {
    service.unsubscribe_by_link(tenant.as_ref(), &query.token).await?;
    Ok(NoContent)
}
