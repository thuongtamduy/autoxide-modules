//! Endpoint quản trị của đợt gửi, dưới `/api/v1/engage/newsletter/campaigns…`. Logic ở `campaigns.rs`, `sending.rs`.

use std::sync::Arc;

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::mail::Mail;
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged, changed};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::campaigns::{CampaignChanges, Command, NewCampaign, Progress};
use super::entity::Campaign;
use super::lists_http::version_string;
use super::service::NewsletterService;
use crate::permissions::{NEWSLETTER_DELETE, NEWSLETTER_MANAGE, NEWSLETTER_READ, NEWSLETTER_SEND};

pub(crate) fn routes(service: Arc<NewsletterService>) -> Routes {
    // Đợt đang gửi vẫn gửi tiếp khi khách ở chế độ chỉ đọc: phải dừng được.
    let duties = routes![pause_campaign, cancel_campaign].allowed_while_read_only();
    let others = routes![
        list_campaigns,
        create_campaign,
        get_campaign,
        update_campaign,
        delete_campaign,
        preview_campaign,
        test_campaign,
        send_campaign,
        schedule_campaign,
        resume_campaign,
        sending_readiness
    ];
    duties.merge(others).with_state(service)
}

/// A campaign without its texts (list view).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CampaignSummary {
    id: Uuid,
    org_id: Uuid,
    list_id: Uuid,
    /// Without the advertising label, which the server adds when it sends.
    #[schema(example = "New arrivals this week")]
    subject: String,
    /// `draft`, `scheduled`, `sending`, `paused`, `done`, `canceled` or `failed`.
    #[schema(example = "draft")]
    status: String,
    scheduled_at: Option<Timestamp>,
    started_at: Option<Timestamp>,
    finished_at: Option<Timestamp>,
    /// Why the campaign stopped by itself (`paused` or `failed`).
    error_code: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// The `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<&Campaign> for CampaignSummary {
    fn from(campaign: &Campaign) -> Self {
        CampaignSummary {
            id: campaign.id,
            org_id: campaign.org_id,
            list_id: campaign.list_id,
            subject: campaign.subject.clone(),
            status: campaign.status.clone(),
            scheduled_at: campaign.scheduled_at,
            started_at: campaign.started_at,
            finished_at: campaign.finished_at,
            error_code: campaign.error_code.clone(),
            created_at: campaign.created_at,
            updated_at: campaign.updated_at,
            version: version_string(campaign.updated_at),
        }
    }
}

/// A campaign.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CampaignResponse {
    #[serde(flatten)]
    summary: CampaignSummary,
    body_text: String,
    /// The HTML after cleaning, or `null`. In an admin page show it only in a sandboxed `<iframe>`.
    body_html: Option<String>,
}

impl From<Campaign> for CampaignResponse {
    fn from(campaign: Campaign) -> Self {
        CampaignResponse {
            summary: CampaignSummary::from(&campaign),
            body_text: campaign.body_text,
            body_html: campaign.body_html,
        }
    }
}

/// How far a campaign is, in recipients.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProgressResponse {
    /// Waiting for their turn, or put off because the address already got 3 newsletters in 24 hours.
    pending: i64,
    /// Handed to the mail queue; the mail log of the `mail` module says what became of each mail.
    sent: i64,
    /// Not sent on purpose: they unsubscribed, are in the do-not-send list, asked for deletion, or the campaign was canceled.
    skipped: i64,
    /// Could not be sent, or came back.
    failed: i64,
}

impl From<Progress> for ProgressResponse {
    fn from(progress: Progress) -> Self {
        ProgressResponse {
            pending: progress.pending,
            sent: progress.sent,
            skipped: progress.skipped,
            failed: progress.failed,
        }
    }
}

/// A campaign with its progress.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CampaignWithProgress {
    #[serde(flatten)]
    campaign: CampaignResponse,
    /// Counts grow while the campaign prepares its recipients.
    progress: ProgressResponse,
}

impl From<(Campaign, Progress)> for CampaignWithProgress {
    fn from((campaign, progress): (Campaign, Progress)) -> Self {
        CampaignWithProgress { campaign: campaign.into(), progress: progress.into() }
    }
}

fn tagged(campaign: Campaign) -> Tagged<CampaignResponse> {
    Tagged { version: campaign.updated_at, data: campaign.into() }
}

/// A new draft.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCampaignRequest {
    /// The list that receives it.
    pub list_id: Uuid,
    /// 1 to 150 characters, true to the content. The server puts the advertising label (`[QC]` or `[AD]`) in front.
    #[schema(example = "New arrivals this week")]
    pub subject: String,
    /// Plain-text body, 1 to 20000 characters. The server adds the footer (sender, ways to unsubscribe) below it.
    pub body_text: String,
    /// HTML body, at most 80 KiB and 5000 tags: mail apps cut longer mails, and the footer with them. Only layout tags stay (headings, paragraphs, lists, tables, links, pictures over
    /// `https`): scripts, forms, frames, `style`, `class` and event attributes are removed.
    pub body_html: Option<String>,
}

impl From<CreateCampaignRequest> for NewCampaign {
    fn from(input: CreateCampaignRequest) -> Self {
        NewCampaign {
            list_id: input.list_id,
            subject: input.subject,
            body_text: input.body_text,
            body_html: input.body_html,
        }
    }
}

/// Changes to a campaign; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCampaignRequest {
    /// 1 to 150 characters.
    subject: Option<String>,
    /// 1 to 20000 characters.
    body_text: Option<String>,
    /// At most 80 KiB and 5000 tags, cleaned as on creation; an empty string removes the HTML body.
    body_html: Option<String>,
}

/// Filters of the campaign list.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
pub(crate) struct CampaignQuery {
    /// Only campaigns to this list.
    list_id: Option<Uuid>,
    limit: Option<String>,
    cursor: Option<String>,
    order: Option<String>,
}

/// List campaigns.
///
/// Requires `engage.newsletter.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/newsletter/campaigns",
    permission = "engage.newsletter.read",
    params(CampaignQuery),
    responses(
        (status = 200, description = "One page of campaigns, without their texts.", body = Page<CampaignSummary>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_campaigns(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<CampaignQuery>,
) -> Result<Page<CampaignSummary>, Error> {
    principal.may_attempt(&NEWSLETTER_READ)?;
    let page = PageRequest::try_from(PageQuery::new(query.limit, query.cursor, query.order))?;
    let found = service.list_campaigns(&tenant, &principal, query.list_id, &page).await?;
    Ok(found.map(|campaign| CampaignSummary::from(&campaign)))
}

/// Write a campaign.
///
/// Requires `engage.newsletter.manage`. It stays a draft until someone with `engage.newsletter.send` sends or schedules it.
#[endpoint(
    post,
    path = "/newsletter/campaigns",
    permission = "engage.newsletter.manage",
    request_body = CreateCampaignRequest,
    responses(
        (status = 201, description = "Created.", body = Data<CampaignResponse>),
        (status = 404, description = "No list with this id; code `engage.newsletter_list_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateCampaignRequest>,
) -> Result<Created<CampaignResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_MANAGE)?;
    let campaign = service.create_campaign(&tenant, &principal, input.into()).await?;
    let version = campaign.updated_at;
    let location = format!("/engage/newsletter/campaigns/{}", campaign.id);
    Ok(Created::new(location, campaign.into()).tagged(version))
}

/// Get a campaign with its progress.
///
/// Requires `engage.newsletter.read`.
#[endpoint(
    get,
    path = "/newsletter/campaigns/{id}",
    permission = "engage.newsletter.read",
    params(("id" = Uuid, Path, description = "Id of the campaign.")),
    responses(
        (status = 200, description = "The campaign.", body = Data<CampaignWithProgress>, etag),
        (status = 404, description = "No campaign with this id; code `engage.newsletter_campaign_not_found`.", body = Problem),
    )
)]
async fn get_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CampaignWithProgress>, Error> {
    principal.may_attempt(&NEWSLETTER_READ)?;
    let found = service.get_campaign(&tenant, &principal, id).await?;
    Ok(Tagged { version: found.0.updated_at, data: found.into() })
}

/// Change a campaign that was not sent.
///
/// Requires `engage.newsletter.manage` and the `If-Match` header. A scheduled campaign becomes a draft again: someone with
/// `engage.newsletter.send` must schedule it again.
#[endpoint(
    patch,
    path = "/newsletter/campaigns/{id}",
    permission = "engage.newsletter.manage",
    params(("id" = Uuid, Path, description = "Id of the campaign."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the campaign since: `412`.")),
    request_body = UpdateCampaignRequest,
    responses(
        (status = 200, description = "The campaign after the change.", body = Data<CampaignResponse>, etag),
        (status = 404, description = "No campaign with this id; code `engage.newsletter_campaign_not_found`.", body = Problem),
        (status = 409, description = "It is being sent or was sent; code `engage.newsletter_campaign_status`.", body = Problem),
        (status = 412, description = "The campaign changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateCampaignRequest>,
) -> Result<Tagged<CampaignResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_MANAGE)?;
    let expected = if_match.required()?;
    let changes = CampaignChanges {
        subject: input.subject,
        body_text: input.body_text,
        body_html: input.body_html,
    };
    Ok(tagged(service.update_campaign(&tenant, &principal, id, changes, expected).await?))
}

/// Delete a campaign that was not sent.
///
/// Requires `engage.newsletter.delete` and the `If-Match` header. A campaign that was sent, even in part, stays: it is the
/// record of what was sent to whom.
#[endpoint(
    delete,
    path = "/newsletter/campaigns/{id}",
    permission = "engage.newsletter.delete",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the campaign."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the campaign since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No campaign with this id; code `engage.newsletter_campaign_not_found`.", body = Problem),
        (status = 409, description = "It is being sent or was sent; code `engage.newsletter_campaign_status`.", body = Problem),
        (status = 412, description = "The campaign changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&NEWSLETTER_DELETE)?;
    let expected = if_match.required()?;
    service.delete_campaign(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// The mail as readers will get it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PreviewResponse {
    /// With the advertising label.
    #[schema(example = "[AD] New arrivals this week")]
    subject: String,
    /// With the footer; its links do not work.
    text: String,
    /// The whole HTML page, or `null`. Show it only in a sandboxed `<iframe>`.
    html: Option<String>,
}

impl From<Mail> for PreviewResponse {
    fn from(mail: Mail) -> Self {
        PreviewResponse { subject: mail.subject, text: mail.text, html: mail.html }
    }
}

/// Preview a campaign.
///
/// Requires `engage.newsletter.read`. Nothing is sent.
#[endpoint(
    get,
    path = "/newsletter/campaigns/{id}/preview",
    permission = "engage.newsletter.read",
    params(("id" = Uuid, Path, description = "Id of the campaign.")),
    responses(
        (status = 200, description = "The mail, with label and footer.", body = Data<PreviewResponse>),
        (status = 404, description = "No campaign with this id; code `engage.newsletter_campaign_not_found`.", body = Problem),
        (status = 409, description = "The sender's details are incomplete; code `engage.newsletter_sender_incomplete`.", body = Problem),
    )
)]
async fn preview_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<PreviewResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_READ)?;
    let mail = service.preview_campaign(&tenant, &principal, id).await?;
    Ok(Data { data: mail.into() })
}

/// Where to send a test mail.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TestRequest {
    /// The sender's own address, or one of the tenant setting `engage.newsletter_test_emails`.
    #[schema(example = "editor@example.com")]
    email: String,
}

/// Send a test mail of a campaign to your own people.
///
/// Requires `engage.newsletter.send`. At most 20 a day per person.
#[endpoint(
    post,
    path = "/newsletter/campaigns/{id}/test",
    permission = "engage.newsletter.send",
    params(("id" = Uuid, Path, description = "Id of the campaign.")),
    request_body = TestRequest,
    responses(
        (status = 204, description = "Queued."),
        (status = 404, description = "No campaign with this id; code `engage.newsletter_campaign_not_found`.", body = Problem),
        (status = 409, description = "The sender's details are incomplete; code `engage.newsletter_sender_incomplete`.", body = Problem),
        (status = 422, description = "The address is not one of your own; see `errors`.", body = Problem),
        (status = 429, description = "Too many test mails; code `engage.too_many_submissions`.", body = Problem),
    )
)]
async fn test_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<TestRequest>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&NEWSLETTER_SEND)?;
    service.test_campaign(&tenant, &principal, id, &input.email).await?;
    Ok(NoContent)
}

/// The version of the campaign to send.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct VersionQuery {
    /// The `version` you read, the same as in `If-Match`. Required for an AI agent: the approval of a person covers this version
    /// only, so changing the campaign after the approval stops the sending.
    version: Option<String>,
}

/// Phiên bản được gửi. Yêu cầu duyệt của agent gắn với địa chỉ request (core không gắn `If-Match`), nên phiên bản phải nằm trong địa chỉ:
/// không thì agent xin duyệt thư A, sửa thành thư B rồi dùng lại lần duyệt đó.
fn version_to_send(
    principal: &Principal,
    if_match: IfMatch,
    query: &VersionQuery,
) -> Result<Option<Timestamp>, Error> {
    let expected = if_match.required()?;
    let Some(version) = &query.version else {
        if principal.actor_kind() != ActorKind::Agent {
            return Ok(expected);
        }
        return Err(Error::validation(vec![FieldError::new(
            "version",
            "required",
            "must be the version of the campaign to send",
        )]));
    };
    match IfMatch::from_value(version) {
        IfMatch::Version(version) if expected.is_none_or(|expected| expected == version) => {
            Ok(Some(version))
        }
        _ => Err(changed()),
    }
}

/// Send a campaign now.
///
/// Requires `engage.newsletter.send` and the `If-Match` header, so that what goes out is the version you read. It goes to
/// everyone subscribed to the list at this moment, in the background; each person is checked again right before their mail. An
/// address gets at most 3 newsletters in 24 hours: a mail over that waits.
#[endpoint(
    post,
    path = "/newsletter/campaigns/{id}/send",
    permission = "engage.newsletter.send",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the campaign."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the campaign since: `412`."), VersionQuery),
    responses(
        (status = 200, description = "Sending started.", body = Data<CampaignResponse>, etag),
        (status = 404, description = "No campaign with this id; code `engage.newsletter_campaign_not_found`.", body = Problem),
        (status = 409, description = "The sender's details are incomplete (`engage.newsletter_sender_incomplete`), or it was already sent (`engage.newsletter_campaign_status`).", body = Problem),
        (status = 412, description = "The campaign changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn send_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(version): Query<VersionQuery>,
    if_match: IfMatch,
) -> Result<Tagged<CampaignResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_SEND)?;
    let expected = version_to_send(&principal, if_match, &version)?;
    let command = Command::Send;
    Ok(tagged(service.command_campaign(&tenant, &principal, id, command, expected).await?))
}

/// When to send a campaign.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScheduleRequest {
    /// At most a year ahead.
    at: Timestamp,
}

/// Schedule a campaign.
///
/// Requires `engage.newsletter.send` and the `If-Match` header. At that time your rights are checked again: if you may no longer
/// send, the campaign becomes `failed` and nothing goes out. Changing the campaign cancels the schedule.
#[endpoint(
    post,
    path = "/newsletter/campaigns/{id}/schedule",
    permission = "engage.newsletter.send",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the campaign."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the campaign since: `412`."), VersionQuery),
    request_body = ScheduleRequest,
    responses(
        (status = 200, description = "Scheduled.", body = Data<CampaignResponse>, etag),
        (status = 404, description = "No campaign with this id; code `engage.newsletter_campaign_not_found`.", body = Problem),
        (status = 409, description = "The sender's details are incomplete (`engage.newsletter_sender_incomplete`), or it was already sent (`engage.newsletter_campaign_status`).", body = Problem),
        (status = 412, description = "The campaign changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The time is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn schedule_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(version): Query<VersionQuery>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<ScheduleRequest>,
) -> Result<Tagged<CampaignResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_SEND)?;
    let expected = version_to_send(&principal, if_match, &version)?;
    let command = Command::Schedule(input.at);
    Ok(tagged(service.command_campaign(&tenant, &principal, id, command, expected).await?))
}

/// Pause a campaign being sent.
///
/// Requires `engage.newsletter.send`. Mails already handed to the mail queue still go out.
#[endpoint(
    post,
    path = "/newsletter/campaigns/{id}/pause",
    permission = "engage.newsletter.send",
    params(("id" = Uuid, Path, description = "Id of the campaign.")),
    responses(
        (status = 200, description = "Paused.", body = Data<CampaignResponse>, etag),
        (status = 404, description = "No campaign with this id; code `engage.newsletter_campaign_not_found`.", body = Problem),
        (status = 409, description = "It is not being sent; code `engage.newsletter_campaign_status`.", body = Problem),
    )
)]
async fn pause_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CampaignResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_SEND)?;
    let command = Command::Pause;
    Ok(tagged(service.command_campaign(&tenant, &principal, id, command, None).await?))
}

/// Resume a paused campaign.
///
/// Requires `engage.newsletter.send`. It goes on with the people who did not get it yet.
#[endpoint(
    post,
    path = "/newsletter/campaigns/{id}/resume",
    permission = "engage.newsletter.send",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the campaign.")),
    responses(
        (status = 200, description = "Sending goes on.", body = Data<CampaignResponse>, etag),
        (status = 404, description = "No campaign with this id; code `engage.newsletter_campaign_not_found`.", body = Problem),
        (status = 409, description = "It is not paused (`engage.newsletter_campaign_status`), or the sender's details are incomplete (`engage.newsletter_sender_incomplete`).", body = Problem),
    )
)]
async fn resume_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CampaignResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_SEND)?;
    let command = Command::Resume;
    Ok(tagged(service.command_campaign(&tenant, &principal, id, command, None).await?))
}

/// Cancel a campaign.
///
/// Requires `engage.newsletter.send`. The people who did not get it yet never will.
#[endpoint(
    post,
    path = "/newsletter/campaigns/{id}/cancel",
    permission = "engage.newsletter.send",
    params(("id" = Uuid, Path, description = "Id of the campaign.")),
    responses(
        (status = 200, description = "Canceled.", body = Data<CampaignResponse>, etag),
        (status = 404, description = "No campaign with this id; code `engage.newsletter_campaign_not_found`.", body = Problem),
        (status = 409, description = "It is a draft, finished or already canceled; code `engage.newsletter_campaign_status`.", body = Problem),
    )
)]
async fn cancel_campaign(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CampaignResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_SEND)?;
    let command = Command::Cancel;
    Ok(tagged(service.command_campaign(&tenant, &principal, id, command, None).await?))
}

/// Whether campaigns can be sent now.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ReadinessResponse {
    ready: bool,
    /// Settings still to set, or set to something that cannot be used (`PUT /api/v1/kernel/settings/{name}`).
    missing: Vec<String>,
}

impl From<Vec<&'static str>> for ReadinessResponse {
    fn from(missing: Vec<&'static str>) -> Self {
        let missing: Vec<String> = missing.into_iter().map(str::to_owned).collect();
        ReadinessResponse { ready: missing.is_empty(), missing }
    }
}

/// Check whether campaigns can be sent
///
/// Requires `engage.newsletter.read`. The law asks for the sender's details and three ways to refuse in every newsletter; nothing
/// is sent until they are set.
#[endpoint(
    get,
    path = "/newsletter/readiness",
    permission = "engage.newsletter.read",
    responses((status = 200, description = "What is still missing.", body = Data<ReadinessResponse>))
)]
async fn sending_readiness(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<ReadinessResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_READ)?;
    let missing = service.missing_settings(&tenant).await?;
    Ok(Data { data: missing.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lần duyệt của người chỉ dùng được cho đúng phiên bản nằm trong địa chỉ request.
    #[test]
    fn agent_phai_neu_phien_ban_duoc_duyet() {
        let person = Principal::new(Uuid::from_u128(1), [] as [String; 0]);
        let agent = person.clone().with_actor_kind(ActorKind::Agent);
        let now = Timestamp::now();
        let version = version_string(now);
        let send = |who: &Principal, tag: &str, version: Option<&str>| {
            let query = VersionQuery { version: version.map(str::to_owned) };
            version_to_send(who, IfMatch::from_value(tag), &query)
                .map_err(|error| error.code().to_owned())
        };
        assert_eq!(send(&person, "*", None), Ok(None));
        assert_eq!(send(&agent, "*", None), Err("validation_failed".to_owned()));
        assert_eq!(send(&agent, "*", Some(&version)), Ok(Some(now)));
        assert_eq!(send(&agent, &version, Some(&version)), Ok(Some(now)));
        for wrong in ["*", "1796112000000000"] {
            assert_eq!(send(&agent, &version, Some(wrong)), Err("precondition_failed".to_owned()));
        }
    }
}
