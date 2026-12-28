//! Endpoint quản trị của người đăng ký, danh sách không gửi và dữ liệu theo email, dưới `/api/v1/engage/newsletter/…`. Handler: lấy dữ liệu vào → kiểm quyền sớm → gọi service
//! → trả envelope. Danh sách bản tin ở `lists_http.rs`, endpoint công
//! khai ở `public_http.rs`.
//!
//! Email không bao giờ nằm trong địa chỉ của lệnh xuất / xoá (`POST` với thân JSON): địa chỉ request vào nhật ký truy cập của
//! proxy.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, NoStore, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::consent::ConsentFilter;
use super::entity::Blocked;
use super::leave::{RefusalOutcome, StaffRefusal};
use super::privacy::{AddressData, ConsentData, ErasureOutcome};
use super::service::NewsletterService;
use super::subscribers::{Import, ImportOutcome, ImportedPerson, SubscriberFilter, SubscriberView};
use crate::permissions::{
    NEWSLETTER_DELETE, NEWSLETTER_EXPORT, NEWSLETTER_MANAGE, NEWSLETTER_READ,
};

pub(crate) fn routes(service: Arc<NewsletterService>) -> Routes {
    // Từ chối, chặn và xoá dữ liệu không được hoãn vì khách đang ở chế độ chỉ đọc.
    let duties =
        routes![record_refusal, block_address, delete_subscriber, erase_address, export_address]
            .allowed_while_read_only();
    // Chỉ đọc, là `POST` để email không nằm trong địa chỉ.
    let searches = routes![search_subscribers, search_blocked].allowed_while_read_only();
    let others =
        routes![import_subscribers, list_subscribers, list_blocked, unblock_address, list_consents];
    duties.merge(searches).merge(others).with_state(service)
}

// ---- người đăng ký -----------------------------------------------------------------------------------------------

/// People to add to a list, who agreed somewhere else.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportRequest {
    /// Where and how they agreed, 1 to 300 characters. It is kept as proof.
    #[schema(example = "Paper form at the Da Nang shop, box 'weekly news' ticked")]
    consent_source: String,
    /// The words they agreed to, 1 to 2000 characters.
    consent_text: String,
    /// When they agreed (the latest of them).
    consented_at: Timestamp,
    /// 1 to 1000 people.
    subscribers: Vec<ImportPersonRequest>,
}

/// One person to add.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportPersonRequest {
    #[schema(example = "ada@example.com")]
    email: String,
    /// At most 200 characters.
    name: Option<String>,
    /// `vi` or `en`; omitted: the language of the list.
    locale: Option<String>,
}

/// What an import did.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ImportResponse {
    /// People added to the list.
    added: usize,
    already_subscribed: usize,
    /// People left out because they refused this list or every newsletter, asked for their data to be deleted, or are in
    /// the do-not-send list.
    refused: usize,
}

impl From<ImportOutcome> for ImportResponse {
    fn from(outcome: ImportOutcome) -> Self {
        ImportResponse {
            added: outcome.added,
            already_subscribed: outcome.already_subscribed,
            refused: outcome.refused,
        }
    }
}

/// Import people who already agreed.
///
/// Requires `engage.newsletter.manage`. Only for people who agreed, before, to receive these mails: sending without that
/// consent is illegal, and what you write here is the proof. People who refused before are left out. For an AI agent a person
/// has to approve it, with at most about 400 people at once; the request for approval keeps the addresses for up to 31 days.
#[endpoint(
    post,
    path = "/newsletter/lists/{id}/import",
    permission = "engage.newsletter.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the list.")),
    request_body = ImportRequest,
    responses(
        (status = 200, description = "How many people were added and left out.", body = Data<ImportResponse>),
        (status = 404, description = "No list with this id; code `engage.newsletter_list_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`. Nobody was added.", body = Problem),
    )
)]
async fn import_subscribers(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ImportRequest>,
) -> Result<Data<ImportResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_MANAGE)?;
    let people = input.subscribers.into_iter().map(|person| ImportedPerson {
        email: person.email,
        name: person.name,
        locale: person.locale,
    });
    let import = Import {
        consent_source: input.consent_source,
        consent_text: input.consent_text,
        consented_at: input.consented_at,
        people: people.collect(),
    };
    let outcome = service.import_subscribers(&tenant, &principal, id, import).await?;
    Ok(Data { data: outcome.into() })
}

/// Filters of the subscriber list. To find people by address, use `POST /newsletter/subscribers/search`.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubscriberQuery {
    /// Only people with a subscription to this list.
    list_id: Option<Uuid>,
    /// Only people with a subscription in this state: `pending`, `subscribed` or `unsubscribed`.
    status: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
    order: Option<String>,
}

/// A subscriber with their subscriptions.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubscriberResponse {
    id: Uuid,
    org_id: Uuid,
    #[schema(example = "ada@example.com")]
    email: String,
    name: Option<String>,
    #[schema(example = "vi")]
    locale: String,
    created_at: Timestamp,
    subscriptions: Vec<SubscriptionResponse>,
}

/// One subscription of a person.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubscriptionResponse {
    list_id: Uuid,
    /// `pending` (waiting for the person to confirm), `subscribed` or `unsubscribed`.
    #[schema(example = "subscribed")]
    status: String,
    confirmed_at: Option<Timestamp>,
    unsubscribed_at: Option<Timestamp>,
}

impl From<SubscriberView> for SubscriberResponse {
    fn from(view: SubscriberView) -> Self {
        let subscriptions = view.subscriptions.into_iter().map(|row| SubscriptionResponse {
            list_id: row.list_id,
            status: row.status,
            confirmed_at: row.confirmed_at,
            unsubscribed_at: row.unsubscribed_at,
        });
        SubscriberResponse {
            subscriptions: subscriptions.collect(),
            id: view.person.id,
            org_id: view.person.org_id,
            email: view.person.email,
            name: view.person.name,
            locale: view.person.locale,
            created_at: view.person.created_at,
        }
    }
}

/// List subscribers.
///
/// Requires `engage.newsletter.read` (personal data). `list_id` and `status` together mean "with this status on this list".
#[endpoint(
    get,
    path = "/newsletter/subscribers",
    permission = "engage.newsletter.read",
    params(SubscriberQuery),
    responses(
        (status = 200, description = "One page of subscribers.", body = Page<SubscriberResponse>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_subscribers(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<SubscriberQuery>,
) -> Result<NoStore<Page<SubscriberResponse>>, Error> {
    principal.may_attempt(&NEWSLETTER_READ)?;
    let page = PageRequest::try_from(PageQuery::new(query.limit, query.cursor, query.order))?;
    let filter = SubscriberFilter { email: None, list_id: query.list_id, status: query.status };
    let found = service.list_subscribers(&tenant, &principal, filter, &page).await?;
    Ok(NoStore(found.map(SubscriberResponse::from)))
}

/// Which subscribers to find.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubscriberSearchRequest {
    /// Part of the address.
    #[schema(example = "ada@example.com")]
    pub email: String,
    /// Only people with a subscription to this list.
    pub list_id: Option<Uuid>,
    /// Only people with a subscription in this state: `pending`, `subscribed` or `unsubscribed`.
    pub status: Option<String>,
}

/// Find subscribers by address.
///
/// Requires `engage.newsletter.read` (personal data). Same answer as `GET /newsletter/subscribers`; the address is sent
/// in the body because URLs are written to access logs.
#[endpoint(
    post,
    path = "/newsletter/subscribers/search",
    permission = "engage.newsletter.read",
    params(PageQuery),
    request_body = SubscriberSearchRequest,
    responses(
        (status = 200, description = "One page of subscribers.", body = Page<SubscriberResponse>),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn search_subscribers(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
    ValidJson(input): ValidJson<SubscriberSearchRequest>,
) -> Result<NoStore<Page<SubscriberResponse>>, Error> {
    principal.may_attempt(&NEWSLETTER_READ)?;
    let page = PageRequest::try_from(page)?;
    let filter =
        SubscriberFilter { email: Some(input.email), list_id: input.list_id, status: input.status };
    let found = service.list_subscribers(&tenant, &principal, filter, &page).await?;
    Ok(NoStore(found.map(SubscriberResponse::from)))
}

/// What was deleted about a person, and what the law requires to keep.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ErasureResponse {
    /// Subscribers deleted (one per unit that had the address), with their subscriptions.
    erased: usize,
    /// The proof of consents and refusals, without the address, is kept until then (Decree 91/2020/ND-CP, Article 11);
    /// `null` when there is none. Tell the person: they have the right to know what is kept, why and how long.
    kept_until: Option<Timestamp>,
    /// `true`: other units, where you may not delete, still keep this address. Ask someone who may there, or for the whole
    /// organization: the person asked all of it. No mail is sent to them before that is done.
    elsewhere: bool,
    /// A mail telling the person exactly that was queued. When `false` and something was erased, tell them another way.
    notified: bool,
}

impl From<ErasureOutcome> for ErasureResponse {
    fn from(outcome: ErasureOutcome) -> Self {
        ErasureResponse {
            erased: outcome.erased,
            kept_until: outcome.kept_until,
            elsewhere: outcome.elsewhere,
            notified: outcome.notified,
        }
    }
}

/// Delete a subscriber for good.
///
/// Requires `engage.newsletter.delete`. Same as deleting everything about their address (`POST /newsletter/data/erase`).
#[endpoint(
    delete,
    path = "/newsletter/subscribers/{id}",
    permission = "engage.newsletter.delete",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the subscriber.")),
    responses(
        (status = 200, description = "Deleted; what is kept and until when.", body = Data<ErasureResponse>),
        (status = 404, description = "No subscriber with this id; code `engage.newsletter_subscriber_not_found`.", body = Problem),
    )
)]
async fn delete_subscriber(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ErasureResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_DELETE)?;
    Ok(Data { data: service.erase_subscriber(&tenant, &principal, id).await?.into() })
}

/// A refusal received by email or phone.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RefusalRequest {
    #[schema(example = "ada@example.com")]
    pub email: String,
    /// How the person asked: `email`, `phone` or `other`.
    #[schema(example = "phone")]
    pub channel: String,
    /// When you received the request; omitted: now.
    pub received_at: Option<Timestamp>,
    /// At most 300 characters, kept in the log.
    pub note: Option<String>,
    /// Only these lists. Omitted or empty: every newsletter, also lists created later.
    pub list_ids: Option<Vec<Uuid>>,
    /// Unit that records the refusal when the address has no subscription. Omitted: your only unit.
    pub org_id: Option<Uuid>,
}

impl From<RefusalRequest> for StaffRefusal {
    fn from(input: RefusalRequest) -> Self {
        StaffRefusal {
            email: input.email,
            channel: input.channel,
            received_at: input.received_at,
            note: input.note,
            list_ids: input.list_ids.unwrap_or_default(),
            org_id: input.org_id,
        }
    }
}

/// What recording a refusal did.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RefusalResponse {
    /// Lists the person left now.
    unsubscribed: usize,
    /// The address was added to the do-not-send list now.
    blocked: bool,
}

impl From<RefusalOutcome> for RefusalResponse {
    fn from(outcome: RefusalOutcome) -> Self {
        RefusalResponse { unsubscribed: outcome.unsubscribed, blocked: outcome.blocked }
    }
}

/// Record a refusal received by email or phone.
///
/// Requires `engage.newsletter.manage`. Do it as soon as you receive the request: it takes effect at once, also for a
/// campaign being sent, and the person gets one mail that confirms it.
#[endpoint(
    post,
    path = "/newsletter/refusals",
    permission = "engage.newsletter.manage",
    request_body = RefusalRequest,
    responses(
        (status = 200, description = "Recorded.", body = Data<RefusalResponse>),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn record_refusal(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<RefusalRequest>,
) -> Result<Data<RefusalResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_MANAGE)?;
    Ok(Data { data: service.record_refusal(&tenant, &principal, input.into()).await?.into() })
}

// ---- danh sách không gửi -----------------------------------------------------------------------------------------

/// An address that receives no newsletter, whatever its subscriptions.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct BlockedResponse {
    id: Uuid,
    org_id: Uuid,
    /// `null` once the person asked for their data to be deleted: the entry still works.
    #[schema(example = "ada@example.com")]
    email: Option<String>,
    /// `manual`, `refused_all`, `hard_bounce` or `complaint`.
    #[schema(example = "manual")]
    reason: String,
    note: Option<String>,
    created_at: Timestamp,
}

impl From<Blocked> for BlockedResponse {
    fn from(row: Blocked) -> Self {
        BlockedResponse {
            id: row.id,
            org_id: row.org_id,
            email: row.email,
            reason: row.reason,
            note: row.note,
            created_at: row.created_at,
        }
    }
}

/// An address to add to the do-not-send list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlockRequest {
    #[schema(example = "ada@example.com")]
    pub email: String,
    /// At most 300 characters.
    pub note: Option<String>,
    /// Unit that keeps the entry; omitted: your only unit. The entry works for the whole tenant.
    pub org_id: Option<Uuid>,
}

/// List the addresses that receive no newsletter.
///
/// Requires `engage.newsletter.read` (personal data). To look up one address, use `POST /newsletter/blocked/search`.
#[endpoint(
    get,
    path = "/newsletter/blocked",
    permission = "engage.newsletter.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of addresses.", body = Page<BlockedResponse>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_blocked(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<NoStore<Page<BlockedResponse>>, Error> {
    principal.may_attempt(&NEWSLETTER_READ)?;
    let page = PageRequest::try_from(page)?;
    let found = service.list_blocked(&tenant, &principal, None, &page).await?;
    Ok(NoStore(found.map(BlockedResponse::from)))
}

/// The address to look up in the do-not-send list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlockedSearchRequest {
    /// The whole address.
    #[schema(example = "ada@example.com")]
    pub email: String,
}

/// Look up an address in the do-not-send list.
///
/// Requires `engage.newsletter.read` (personal data). Also finds entries that no longer show their address. The address
/// is sent in the body because URLs are written to access logs.
#[endpoint(
    post,
    path = "/newsletter/blocked/search",
    permission = "engage.newsletter.read",
    params(PageQuery),
    request_body = BlockedSearchRequest,
    responses(
        (status = 200, description = "One page of entries, one per unit and reason.", body = Page<BlockedResponse>),
        (status = 422, description = "The address or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn search_blocked(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
    ValidJson(input): ValidJson<BlockedSearchRequest>,
) -> Result<NoStore<Page<BlockedResponse>>, Error> {
    principal.may_attempt(&NEWSLETTER_READ)?;
    let page = PageRequest::try_from(page)?;
    let found = service.list_blocked(&tenant, &principal, Some(input.email), &page).await?;
    Ok(NoStore(found.map(BlockedResponse::from)))
}

/// Add an address to the do-not-send list.
///
/// Requires `engage.newsletter.manage`. For a person who asks to stop, use `POST /newsletter/refusals`: it also confirms
/// the request to them. An address that is already in the list of the unit is returned as it is.
#[endpoint(
    post,
    path = "/newsletter/blocked",
    permission = "engage.newsletter.manage",
    request_body = BlockRequest,
    responses(
        (status = 200, description = "The entry.", body = Data<BlockedResponse>),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn block_address(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<BlockRequest>,
) -> Result<Data<BlockedResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_MANAGE)?;
    let row =
        service.block_address(&tenant, &principal, &input.email, input.note, input.org_id).await?;
    Ok(Data { data: row.into() })
}

/// Remove an entry from the do-not-send list.
///
/// Requires `engage.newsletter.manage`. The person receives newsletters again only for the lists they are subscribed to.
#[endpoint(
    delete,
    path = "/newsletter/blocked/{id}",
    permission = "engage.newsletter.manage",
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 204, description = "Removed."),
        (status = 404, description = "No entry with this id; code `engage.newsletter_blocked_not_found`.", body = Problem),
    )
)]
async fn unblock_address(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&NEWSLETTER_MANAGE)?;
    service.unblock_address(&tenant, &principal, id).await?;
    Ok(NoContent)
}

// ---- nhật ký đồng ý, dữ liệu theo email --------------------------------------------------------------------------

/// Filters of the consent log.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConsentQuery {
    /// Only this list.
    list_id: Option<Uuid>,
    limit: Option<String>,
    cursor: Option<String>,
    order: Option<String>,
}

/// List the log of consents and refusals.
///
/// Requires `engage.newsletter.export` (personal data): the proof of who agreed or refused, when, and to which words. For one
/// person use `POST /newsletter/data/export`.
#[endpoint(
    get,
    path = "/newsletter/consents",
    permission = "engage.newsletter.export",
    params(ConsentQuery),
    responses(
        (status = 200, description = "One page of the log.", body = Page<ConsentData>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_consents(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ConsentQuery>,
) -> Result<NoStore<Page<ConsentData>>, Error> {
    principal.may_attempt(&NEWSLETTER_EXPORT)?;
    let page = PageRequest::try_from(PageQuery::new(query.limit, query.cursor, query.order))?;
    let filter = ConsentFilter { list_id: query.list_id };
    let found = service.list_consents(&tenant, &principal, filter, &page).await?;
    Ok(NoStore(found.map(ConsentData::from)))
}

/// The address a request is about.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddressRequest {
    #[schema(example = "ada@example.com")]
    email: String,
}

/// Export everything about one address.
///
/// Requires `engage.newsletter.export` (personal data). For a person who asks what you keep about them. Each export is
/// recorded in the audit log.
#[endpoint(
    post,
    path = "/newsletter/data/export",
    permission = "engage.newsletter.export",
    request_body = AddressRequest,
    responses(
        (status = 200, description = "Everything kept about the address; empty lists when nothing is.", body = Data<AddressData>),
        (status = 422, description = "The address is invalid; see `errors`.", body = Problem),
    )
)]
async fn export_address(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<AddressRequest>,
) -> Result<NoStore<Data<AddressData>>, Error> {
    principal.may_attempt(&NEWSLETTER_EXPORT)?;
    let data = service.export_address(&tenant, &principal, &input.email).await?;
    Ok(NoStore(Data { data }))
}

/// Delete everything about one address.
///
/// Requires `engage.newsletter.delete`. Deletes the address, the name and the subscriptions for good. The proof of consents
/// and refusals stays without the address, as long as the law requires, and the person is told so by mail. For an AI agent a
/// person has to approve it, and the request for approval keeps the address for up to 31 days: an agent should rather delete the
/// subscriber by id.
#[endpoint(
    post,
    path = "/newsletter/data/erase",
    permission = "engage.newsletter.delete",
    approval = "agent",
    request_body = AddressRequest,
    responses(
        (status = 200, description = "Deleted; what is kept and until when.", body = Data<ErasureResponse>),
        (status = 422, description = "The address is invalid; see `errors`.", body = Problem),
    )
)]
async fn erase_address(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<AddressRequest>,
) -> Result<Data<ErasureResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_DELETE)?;
    let outcome = service.erase_address(&tenant, &principal, &input.email).await?;
    Ok(Data { data: outcome.into() })
}
