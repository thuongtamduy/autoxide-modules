//! Endpoint REST và tool MCP của lịch đăng / gỡ. Handler / tool: lấy vào → kiểm permission → gọi một hàm service →
//! trả envelope; luật ở `schedules.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::IfMatch;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::version;
use crate::permissions::{CONTENT_PUBLISH, CONTENT_PUBLISH_OWN, CONTENT_READ};
use crate::schedules::{Schedule, ScheduleAction};
use crate::service::EntryService;
use crate::tools::expected_version;

pub(crate) fn routes(service: Arc<EntryService>) -> Routes {
    routes![all_schedules, list_schedules, create_schedule, get_schedule, cancel_schedule]
        .with_state(service)
}

/// A time set to publish or take down a post or page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ScheduleResponse {
    id: Uuid,
    /// The entry to publish or take down.
    entry_id: Uuid,
    /// `publish` or `unpublish` (take down).
    #[schema(example = "publish")]
    action: String,
    /// When it runs (UTC). It may run up to a minute or so later, as the server's job worker picks it up.
    run_at: Timestamp,
    /// `pending` (waiting), `done` (ran), `failed` (could not run: see `error_code`) or `canceled`.
    #[schema(example = "pending")]
    status: String,
    /// For `publish`: the `version` of the entry that will be published (as in the entry and its `ETag`). If the entry
    /// changes before `run_at`, it is not published and the schedule fails with `content.schedule_entry_changed`:
    /// schedule it again.
    entry_version: Option<String>,
    /// Why it failed (the code of the error publishing or taking down by hand would have given, e.g.
    /// `content.path_has_redirect`), or why the server canceled it (`content.schedule_superseded`).
    /// `content.schedule_owner_deleted`: the account that made it was deleted, which ends its waiting schedules at once,
    /// before `run_at`. `permission_revoked`, `actor_revoked` or `credential_revoked`: the person who
    /// made it lost the permission, their account was locked or deleted, or the API key they used was revoked. `null`
    /// otherwise. `content.schedule_missed`: the server could not publish within a day of `run_at`, so it did not publish
    /// that late (a take-down runs however late).
    #[schema(example = "content.path_has_redirect")]
    error_code: Option<String>,
    /// The user who made it; `null` once that account is deleted.
    created_by: Option<Uuid>,
    created_at: Timestamp,
    /// When it stopped waiting (ran, failed or was canceled).
    finished_at: Option<Timestamp>,
}

impl From<Schedule> for ScheduleResponse {
    fn from(row: Schedule) -> Self {
        ScheduleResponse {
            id: row.id,
            entry_id: row.entry_id,
            action: row.action,
            run_at: row.run_at,
            status: row.status,
            entry_version: row.entry_version.map(version),
            error_code: row.error_code,
            created_by: row.created_by,
            created_at: row.created_at,
            finished_at: row.finished_at,
        }
    }
}

/// A time to publish or take down an entry.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateScheduleRequest {
    /// `publish` or `unpublish` (take down).
    #[schema(example = "publish")]
    action: String,
    /// When to run it (UTC, RFC 3339), at most one year ahead. A time in the last hour means "as soon as possible".
    run_at: Timestamp,
}

/// Filters of the list of schedules.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ScheduleListQuery {
    /// Only schedules with this status: `pending`, `done`, `failed` or `canceled`.
    status: Option<String>,
}

/// List the schedules of the website.
///
/// Requires `content.read`. Newest first unless `order=asc`; filter with `status=pending` for what is coming.
#[endpoint(
    get,
    path = "/schedules",
    permission = "content.read",
    params(ScheduleListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of schedules.", body = Page<ScheduleResponse>),
        (status = 422, description = "The status filter or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn all_schedules(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<ScheduleListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ScheduleResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    let found = service.list_all_schedules(&tenant, &principal, filter.status, &request).await?;
    Ok(found.map(ScheduleResponse::from))
}

/// List the schedules of a post or page.
///
/// Requires `content.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/entries/{id}/schedules",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the entry."), PageQuery),
    responses(
        (status = 200, description = "One page of schedules.", body = Page<ScheduleResponse>),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_schedules(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ScheduleResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list_schedules(&tenant, &principal, id, &request).await?.map(ScheduleResponse::from))
}

/// Schedule a post or page to be published or taken down.
///
/// Requires `content.publish` (or `content.publish_own` for an entry you created yourself) and the `If-Match` header, as publishing by hand. At `run_at` the server publishes (or
/// takes down) the entry exactly as by hand, as the user who made the schedule: same checks, events and redirects, with
/// the permissions that user still has then (without that permission, or with a locked account, the schedule fails). A
/// `publish` schedule publishes the version you read: if the entry changes before `run_at`, it is not published (the
/// schedule fails with `content.schedule_entry_changed`). A first publication gets the time it actually ran as its
/// `published_at`. Publishing by hand cancels a waiting `publish` schedule; taking down, archiving or deleting by hand
/// cancels every waiting schedule of the entry. Sends `content.schedule_created`.
#[endpoint(
    post,
    path = "/entries/{id}/schedules",
    permission = ["content.publish", "content.publish_own"],
    request_body = CreateScheduleRequest,
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` of the entry you read (`*`: whatever the version; a `publish` schedule then publishes the current one). Missing: `428`; someone changed the entry since: `412`.")),
    responses(
        (status = 201, description = "Scheduled.", body = Data<ScheduleResponse>),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "The entry already has a waiting schedule of this kind; code `content.schedule_exists` (`param.id`). An `unpublish` schedule for an entry that is not published and has no earlier `publish` schedule; code `content.not_published`. A `publish` schedule for an entry hidden for legal reasons; code `content.entry_restricted`. With `content.publish_own` only, a `publish` schedule for an entry labelled `ai_generated`; code `content.ai_review_required`.", body = Problem),
        (status = 403, description = "Support, delegated, platform staff or view-as access cannot schedule; code `content.schedule_not_allowed`. Only `content.publish_own`, and the entry was not created by you; code `permission_denied`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid (e.g. `run_at` more than an hour ago or more than a year ahead); see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn create_schedule(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<CreateScheduleRequest>,
) -> Result<Created<ScheduleResponse>, Error> {
    crate::scope::may_attempt_any(&principal, &crate::publish_own::EITHER)?;
    let expected = if_match.required()?;
    let action = ScheduleAction::parse(&input.action)?;
    let schedule =
        service.create_schedule(&tenant, &principal, id, action, input.run_at, expected).await?;
    let location = format!("/content/entries/{id}/schedules/{}", schedule.id);
    Ok(Created::new(location, schedule.into()))
}

/// Get a schedule of a post or page.
///
/// Requires `content.read`.
#[endpoint(
    get,
    path = "/entries/{id}/schedules/{schedule_id}",
    permission = "content.read",
    params(
        ("id" = Uuid, Path, description = "Id of the entry."),
        ("schedule_id" = Uuid, Path, description = "Id of the schedule."),
    ),
    responses(
        (status = 200, description = "The schedule.", body = Data<ScheduleResponse>),
        (status = 404, description = "The entry has no such schedule; code `content.schedule_not_found`.", body = Problem),
    )
)]
async fn get_schedule(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, schedule_id)): Path<(Uuid, Uuid)>,
) -> Result<Data<ScheduleResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(Data { data: service.get_schedule(&tenant, &principal, id, schedule_id).await?.into() })
}

/// Cancel a waiting schedule.
///
/// Requires `content.publish`, or `content.publish_own` for an entry you created yourself. The schedule stays in the list as `canceled`. Sends `content.schedule_canceled`.
#[endpoint(
    post,
    path = "/entries/{id}/schedules/{schedule_id}/cancel",
    permission = ["content.publish", "content.publish_own"],
    params(
        ("id" = Uuid, Path, description = "Id of the entry."),
        ("schedule_id" = Uuid, Path, description = "Id of the schedule."),
    ),
    responses(
        (status = 200, description = "The schedule after canceling: `status` is `canceled`.", body = Data<ScheduleResponse>),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`. The entry has no such schedule; code `content.schedule_not_found`.", body = Problem),
        (status = 409, description = "The schedule is no longer waiting (it ran, failed or was canceled); code `content.schedule_not_pending`.", body = Problem),
    )
)]
async fn cancel_schedule(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, schedule_id)): Path<(Uuid, Uuid)>,
) -> Result<Data<ScheduleResponse>, Error> {
    crate::scope::may_attempt_any(&principal, &crate::publish_own::EITHER)?;
    let schedule = service.cancel_schedule(&tenant, &principal, id, schedule_id).await?;
    Ok(Data { data: schedule.into() })
}

// ---- tool MCP ----------------------------------------------------------------------------------------------------

/// The schedules of an entry, one page at a time.
// Đầu vào tool không lồng kiểu schema khác (client MCP không hiểu `$ref`): các trường phân trang chép phẳng.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListSchedulesInput {
    /// Id of the entry.
    id: Uuid,
    /// Maximum number of schedules to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
}

/// A time to publish or take down an entry, at the version of the entry you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScheduleEntryInput {
    /// Id of the entry.
    id: Uuid,
    /// `publish` or `unpublish` (take down).
    action: String,
    /// When to run it (UTC, RFC 3339), at most one year ahead.
    run_at: Timestamp,
    /// The `version` of the entry you read (`get_entry`), or `*`. If someone changed the entry since, the error is
    /// `precondition_failed`. A `publish` schedule publishes this version only.
    version: String,
}

/// A schedule of an entry.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScheduleId {
    /// Id of the entry.
    id: Uuid,
    /// Id of the schedule.
    schedule_id: Uuid,
}

/// The schedules of the whole website, one page at a time.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AllSchedulesInput {
    /// Only schedules with this status: `pending`, `done`, `failed` or `canceled`.
    status: Option<String>,
    /// Maximum number of schedules to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
}

pub(crate) fn tools(service: &Arc<EntryService>) -> Vec<Tool> {
    let (list, create, cancel) = (service.clone(), service.clone(), service.clone());
    let (all, get) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "all_schedules",
            "List the times set to publish or take down posts and pages of the whole website, newest first (`status=pending`: \
             what is coming); follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: AllSchedulesInput| {
                let service = all.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let found = service.list_all_schedules(&tenant, &principal, input.status, &page);
                    Ok::<Page<ScheduleResponse>, Error>(found.await?.map(ScheduleResponse::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "get_schedule",
            "Get one time set to publish or take down a post or page, with its status.",
            move |tenant: TenantContext, principal: Principal, input: ScheduleId| {
                let service = get.clone();
                async move {
                    let found =
                        service.get_schedule(&tenant, &principal, input.id, input.schedule_id);
                    Ok::<_, Error>(ScheduleResponse::from(found.await?))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "list_schedules",
            "List the times set to publish or take down a post or page, newest first, with their status (`pending`, \
             `done`, `failed` with an `error_code`, `canceled`); follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListSchedulesInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let found = service.list_schedules(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<ScheduleResponse>, Error>(found.map(ScheduleResponse::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "schedule_entry",
            "Set a time to publish (`publish`) or take down (`unpublish`) a post or page. At that time the server does \
             it exactly as by hand, as you. A `publish` schedule publishes the version you read: if the entry changes \
             before then, it is not published. Send the `version` of the entry you read (`precondition_failed` if \
             someone changed it since).",
            move |tenant: TenantContext, principal: Principal, input: ScheduleEntryInput| {
                let service = create.clone();
                // Qua MCP là một AI agent (nhãn AI, không tính là người duyệt; `ai_label.rs`).
                async move {
                    let expected = expected_version(&input.version)?;
                    let action = ScheduleAction::parse(&input.action)?;
                    let schedule = service
                        .create_schedule(&tenant, &principal, input.id, action, input.run_at, expected)
                        .await?;
                    Ok::<_, Error>(ScheduleResponse::from(schedule))
                }
            },
        )
        .requires(CONTENT_PUBLISH)
        .or_requires(CONTENT_PUBLISH_OWN),
        Tool::new(
            "cancel_schedule",
            "Cancel a waiting time set to publish or take down a post or page.",
            move |tenant: TenantContext, principal: Principal, input: ScheduleId| {
                let service = cancel.clone();
                // Qua MCP là một AI agent: event ghi đúng loại bên gọi (`ai_label.rs`).
                async move {
                    let schedule = service
                        .cancel_schedule(&tenant, &principal, input.id, input.schedule_id)
                        .await?;
                    Ok::<_, Error>(ScheduleResponse::from(schedule))
                }
            },
        )
        .requires(CONTENT_PUBLISH)
        .or_requires(CONTENT_PUBLISH_OWN),
    ]
}
