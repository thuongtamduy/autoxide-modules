//! Tool MCP của đợt gửi. Cùng service, quyền và mã lỗi với REST (`campaigns_http.rs`): soạn cần `engage.newsletter.manage`, gửi và hẹn
//! cần `engage.newsletter.send` cùng `version`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, changed};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::campaigns::{CampaignChanges, Command};
use super::campaigns_http::{
    CampaignResponse, CampaignSummary, CampaignWithProgress, CreateCampaignRequest,
    PreviewResponse, ReadinessResponse,
};
use super::service::NewsletterService;
use crate::permissions::{NEWSLETTER_DELETE, NEWSLETTER_MANAGE, NEWSLETTER_READ, NEWSLETTER_SEND};

/// A campaign to read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CampaignId {
    /// Id of the campaign.
    id: Uuid,
}

/// A campaign to send.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SendCampaignInput {
    /// Id of the campaign.
    id: Uuid,
    /// The `version` of the campaign you read: only that version is sent. Someone changed it since: `precondition_failed`.
    version: String,
    /// When to send, at most a year ahead; omitted: now.
    at: Option<Timestamp>,
}

/// Which campaigns to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCampaignsInput {
    /// Only campaigns to this list.
    list_id: Option<Uuid>,
    /// How many to return, 1 to 200.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// Changes to a campaign; omitted values stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCampaignInput {
    /// Id of the campaign.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the campaign since: `precondition_failed`.
    version: String,
    /// New subject, without the advertising label.
    subject: Option<String>,
    /// New plain text.
    body_text: Option<String>,
    /// New HTML; an empty string removes it.
    body_html: Option<String>,
}

/// A campaign to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteCampaignInput {
    /// Id of the campaign.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the campaign since: `precondition_failed`.
    version: String,
}

/// A test mail to send.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TestCampaignInput {
    /// Id of the campaign.
    id: Uuid,
    /// Your own address, or one of the tenant setting `engage.newsletter_test_emails`.
    email: String,
}

/// Nothing to give.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoInput {}

/// Where the test mail went.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TestSent {
    /// Id of the campaign.
    id: Uuid,
    /// The mail was handed to the mail queue.
    queued: bool,
}

pub(crate) fn all(service: &Arc<NewsletterService>) -> Vec<Tool> {
    let mut tools = sending(service);
    tools.extend(drafts(service));
    tools.extend(running(service));
    tools
}

/// Liệt kê, sửa, xem trước, gửi thử, xoá.
fn drafts(service: &Arc<NewsletterService>) -> Vec<Tool> {
    let (list, update, delete) = (service.clone(), service.clone(), service.clone());
    let (preview, test, ready) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_newsletter_campaigns",
            "List newsletter campaigns, newest first, without their texts; a `failed` or `paused` one says why in `error_code`.",
            move |tenant: TenantContext, principal: Principal, input: ListCampaignsInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let found =
                        service.list_campaigns(&tenant, &principal, input.list_id, &page).await?;
                    Ok::<Page<CampaignSummary>, Error>(
                        found.map(|campaign| CampaignSummary::from(&campaign)),
                    )
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_READ),
        Tool::new(
            "update_newsletter_campaign",
            "Change a newsletter campaign that was not sent. A scheduled one becomes a draft again and must be scheduled again. \
             Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: UpdateCampaignInput| {
                let service = update.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let changes = CampaignChanges {
                        subject: input.subject,
                        body_text: input.body_text,
                        body_html: input.body_html,
                    };
                    let campaign = service
                        .update_campaign(&tenant, &principal, input.id, changes, expected)
                        .await?;
                    Ok::<_, Error>(CampaignResponse::from(campaign))
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_MANAGE),
        Tool::new(
            "delete_newsletter_campaign",
            "Delete a newsletter campaign that was never sent, for good.",
            move |tenant: TenantContext, principal: Principal, input: DeleteCampaignInput| {
                let service = delete.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    service.delete_campaign(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires_approval_for_agent()
        .requires(NEWSLETTER_DELETE),
        Tool::new(
            "preview_newsletter_campaign",
            "See a newsletter campaign as readers will get it, with the advertising label and the footer. Nothing is sent.",
            move |tenant: TenantContext, principal: Principal, input: CampaignId| {
                let service = preview.clone();
                async move {
                    let mail = service.preview_campaign(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(PreviewResponse::from(mail))
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_READ),
        Tool::new(
            "test_newsletter_campaign",
            "Send one test mail of a newsletter campaign to your own people, at most 20 a day.",
            move |tenant: TenantContext, principal: Principal, input: TestCampaignInput| {
                let service = test.clone();
                async move {
                    service.test_campaign(&tenant, &principal, input.id, &input.email).await?;
                    Ok::<_, Error>(TestSent { id: input.id, queued: true })
                }
            },
        )
        .open_world()
        .requires(NEWSLETTER_SEND),
        Tool::new(
            "get_newsletter_readiness",
            "Check whether newsletters can be sent now, and which settings the law asks for are still missing.",
            move |tenant: TenantContext, _principal: Principal, _input: NoInput| {
                let service = ready.clone();
                async move {
                    let missing = service.missing_settings(&tenant).await?;
                    Ok::<_, Error>(ReadinessResponse::from(missing))
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_READ),
    ]
}

/// Đợt đang chạy: dừng, tiếp tục, huỷ.
fn running(service: &Arc<NewsletterService>) -> Vec<Tool> {
    let command = |name: &'static str, description: &'static str, command: Command| {
        let service = service.clone();
        Tool::new(
            name,
            description,
            move |tenant: TenantContext, principal: Principal, input: CampaignId| {
                let service = service.clone();
                async move {
                    let campaign = service
                        .command_campaign(&tenant, &principal, input.id, command, None)
                        .await?;
                    Ok::<_, Error>(CampaignResponse::from(campaign))
                }
            },
        )
        .requires(NEWSLETTER_SEND)
    };
    vec![
        // Đợt đang gửi vẫn gửi tiếp khi khách ở chế độ chỉ đọc: phải dừng được, như REST.
        command(
            "pause_newsletter_campaign",
            "Pause a newsletter campaign being sent. Mails already handed to the mail queue still go out.",
            Command::Pause,
        )
        .allowed_while_read_only(),
        command(
            "cancel_newsletter_campaign",
            "Cancel a newsletter campaign that is scheduled, being sent or paused: the people who did not get it yet never will.",
            Command::Cancel,
        )
        .destructive()
        .allowed_while_read_only(),
        command(
            "resume_newsletter_campaign",
            "Resume a paused newsletter campaign: it goes on with the people who did not get it yet.",
            Command::Resume,
        )
        .open_world()
        .requires_approval_for_agent(),
    ]
}

fn sending(service: &Arc<NewsletterService>) -> Vec<Tool> {
    let (get, create, send) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "get_newsletter_campaign",
            "Get a newsletter campaign with its texts, its progress and its `version`.",
            move |tenant: TenantContext, principal: Principal, input: CampaignId| {
                let service = get.clone();
                async move {
                    let found = service.get_campaign(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(CampaignWithProgress::from(found))
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_READ),
        Tool::new(
            "create_newsletter_campaign",
            "Write a newsletter campaign as a draft; nothing is sent. The server adds the advertising label and the footer \
             with the sender's details and the ways to unsubscribe: do not write them yourself.",
            move |tenant: TenantContext, principal: Principal, input: CreateCampaignRequest| {
                let service = create.clone();
                async move {
                    let campaign =
                        service.create_campaign(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(CampaignResponse::from(campaign))
                }
            },
        )
        .requires(NEWSLETTER_MANAGE),
        Tool::new(
            "send_newsletter_campaign",
            "Send a newsletter campaign to every subscriber of its list, now or at a later time. It cannot be taken back once \
             sent. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: SendCampaignInput| {
                let service = send.clone();
                async move {
                    // `*` ("bản nào cũng được") không nhận ở đây: agent phải nêu đúng bản đã đọc.
                    let IfMatch::Version(version) = IfMatch::from_value(&input.version) else {
                        return Err(changed());
                    };
                    let command = input.at.map_or(Command::Send, Command::Schedule);
                    let campaign = service
                        .command_campaign(&tenant, &principal, input.id, command, Some(version))
                        .await?;
                    Ok::<_, Error>(CampaignResponse::from(campaign))
                }
            },
        )
        .destructive()
        .open_world()
        .requires_approval_for_agent()
        .requires(NEWSLETTER_SEND),
    ]
}
