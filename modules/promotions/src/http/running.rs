//! Bật, dừng, đóng chương trình; bật tắt cho riêng một nút.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::programs::{page_of, tagged};
use super::views::{BenefitResponse, ProgramResponse};
use crate::entity::{Program, Switch};
use crate::permissions::{PROMOTIONS_PUBLISH, PROMOTIONS_READ};
use crate::programs::phase;
use crate::service::PromotionService;

pub(super) fn routes(service: Arc<PromotionService>) -> Routes {
    routes![
        activate_program,
        pause_program,
        end_program,
        list_program_units,
        list_unit_programs,
        switch_unit_program
    ]
    .with_state(service)
}

/// Why a promotion stops before the end buyers were told.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StopProgramRequest {
    /// Required while it runs. `force_majeure`, `announced_quantity_used_up` and `ordered_by_authority` are the reasons the law accepts (Decree 81/2018, Article 22); `mistake` and
    /// `other` are kept on record, and it is up to you to make good on what buyers were told.
    #[schema(example = "announced_quantity_used_up")]
    pub(crate) reason: Option<String>,
}

/// Whether a promotion holds at a unit and the units below it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SwitchUnitProgramRequest {
    pub(crate) enabled: bool,
    /// Required when you turn off one that runs: see how to pause a promotion.
    pub(crate) reason: Option<String>,
}

/// A unit that turned a promotion on or off for itself and the units below. The nearest one above a sale decides.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProgramUnitResponse {
    program_id: Uuid,
    org_id: Uuid,
    enabled: bool,
    updated_at: Timestamp,
}

impl From<Switch> for ProgramUnitResponse {
    fn from(row: Switch) -> Self {
        ProgramUnitResponse {
            program_id: row.program_id,
            org_id: row.unit_id,
            enabled: row.enabled,
            updated_at: row.updated_at,
        }
    }
}

/// A promotion that is turned on and reaches a unit.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UnitProgramResponse {
    id: Uuid,
    /// The unit it belongs to: this one or one above.
    org_id: Uuid,
    name: String,
    title: String,
    /// `scheduled` or `running`.
    phase: String,
    /// `false`: this unit, or one between it and the promotion, turned it off here.
    enabled: bool,
    #[schema(inline)]
    benefit: BenefitResponse,
    #[schema(example = "VND")]
    currency: String,
    /// `automatic` or `code`.
    trigger: String,
    starts_at: Timestamp,
    ends_at: Timestamp,
}

impl TryFrom<(Program, bool)> for UnitProgramResponse {
    type Error = Error;

    fn try_from((row, enabled): (Program, bool)) -> Result<Self, Error> {
        Ok(UnitProgramResponse {
            benefit: BenefitResponse::of(&row)?,
            phase: phase(&row, Timestamp::now()).to_owned(),
            enabled,
            id: row.id,
            org_id: row.org_id,
            name: row.name,
            title: row.title,
            currency: row.currency,
            trigger: row.trigger,
            starts_at: row.starts_at,
            ends_at: row.ends_at,
        })
    }
}

/// Turn a promotion on.
///
/// Requires `promotions.publish` at its unit and the `If-Match` header. It holds from its start to its end; from now on it cannot be changed without pausing it.
/// Refused while its check finds something that blocks. Already on: nothing happens. An AI agent's call waits for a person's approval.
#[endpoint(
    post,
    path = "/programs/{id}/activate",
    permission = "promotions.publish", approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the promotion."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 200, description = "The promotion, turned on.", body = Data<ProgramResponse>, etag),
        (status = 404, description = "Nothing with this id; code `promotions.program_not_found`.", body = Problem),
        (status = 409, description = "Something is missing (`promotions.not_ready`, see `errors`), it is over (`promotions.program_finished`), or the unit has too many (`promotions.too_many_active`).", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn activate_program(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<ProgramResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_PUBLISH)?;
    let expected = if_match.required()?;
    tagged(service.activate(&tenant, &principal, id, expected).await?)
}

/// Pause a promotion.
///
/// Requires `promotions.publish` at its unit and the `If-Match` header. New orders no longer get it; orders that have it keep it. Turn it on again to go on. Already
/// paused: nothing happens.
#[endpoint(
    post,
    path = "/programs/{id}/pause",
    permission = "promotions.publish",
    params(("id" = Uuid, Path, description = "Id of the promotion."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = StopProgramRequest,
    responses(
        (status = 200, description = "The promotion, paused.", body = Data<ProgramResponse>, etag),
        (status = 404, description = "Nothing with this id; code `promotions.program_not_found`.", body = Problem),
        (status = 409, description = "It is a draft (`promotions.program_not_active`) or over (`promotions.program_finished`).", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The reason is missing or unknown; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn pause_program(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<StopProgramRequest>,
) -> Result<Tagged<ProgramResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_PUBLISH)?;
    let expected = if_match.required()?;
    let reason = input.reason.as_deref();
    tagged(service.stop(&tenant, &principal, id, false, reason, expected).await?)
}

/// End a promotion for good.
///
/// Requires `promotions.publish` at its unit and the `If-Match` header. It cannot be turned on again; orders that have it keep it. Already ended: nothing happens.
#[endpoint(
    post,
    path = "/programs/{id}/end",
    permission = "promotions.publish",
    params(("id" = Uuid, Path, description = "Id of the promotion."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = StopProgramRequest,
    responses(
        (status = 200, description = "The promotion, ended.", body = Data<ProgramResponse>, etag),
        (status = 404, description = "Nothing with this id; code `promotions.program_not_found`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The reason is missing or unknown; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn end_program(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<StopProgramRequest>,
) -> Result<Tagged<ProgramResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_PUBLISH)?;
    let expected = if_match.required()?;
    let reason = input.reason.as_deref();
    tagged(service.stop(&tenant, &principal, id, true, reason, expected).await?)
}

/// List the units that turned a promotion on or off for themselves.
///
/// Requires `promotions.read` at its unit; lists the units you may read. A unit that is not listed follows the units above it, and in the end the promotion.
#[endpoint(
    get,
    path = "/programs/{id}/units",
    permission = "promotions.read",
    params(("id" = Uuid, Path, description = "Id of the promotion."), PageQuery),
    responses(
        (status = 200, description = "One page of units.", body = Page<ProgramUnitResponse>),
        (status = 404, description = "Nothing with this id; code `promotions.program_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_program_units(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ProgramUnitResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    let page = PageRequest::try_from(page)?;
    Ok(service.list_switches(&tenant, &principal, id, &page).await?.map(Into::into))
}

/// List the promotions that reach a unit.
///
/// Requires `promotions.read` at the unit. Those turned on and not over, of the unit itself and the units above it: what buyers of this unit get, and what it may turn off
/// for itself.
#[endpoint(
    get,
    path = "/units/{org_id}/programs",
    permission = "promotions.read",
    params(("org_id" = Uuid, Path, description = "Id of the unit."), PageQuery),
    responses(
        (status = 200, description = "One page of promotions.", body = Page<UnitProgramResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_unit_programs(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(org): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<UnitProgramResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    let page = PageRequest::try_from(page)?;
    page_of(service.unit_programs(&tenant, &principal, org, &page).await?)
}

/// Turn a promotion on or off for one unit.
///
/// Requires `promotions.publish` at that unit, not at the unit of the promotion. It counts for the unit and those below it, unless one of them says otherwise. An AI
/// agent's call waits for a person's approval.
#[endpoint(
    put,
    path = "/units/{org_id}/programs/{id}",
    permission = "promotions.publish", approval = "agent",
    params(("org_id" = Uuid, Path, description = "Id of the unit."), ("id" = Uuid, Path, description = "Id of a promotion of this unit or one above.")),
    request_body = SwitchUnitProgramRequest,
    responses(
        (status = 200, description = "What the unit now says.", body = Data<ProgramUnitResponse>),
        (status = 404, description = "No such promotion reaches the unit; code `promotions.program_not_found`.", body = Problem),
        (status = 422, description = "The reason is missing or unknown; see `errors`.", body = Problem),
    )
)]
async fn switch_unit_program(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((org, id)): Path<(Uuid, Uuid)>,
    ValidJson(input): ValidJson<SwitchUnitProgramRequest>,
) -> Result<Data<ProgramUnitResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_PUBLISH)?;
    let (enabled, reason) = (input.enabled, input.reason.as_deref());
    let row = service.switch_unit(&tenant, &principal, id, org, enabled, reason).await?;
    Ok(Data { data: row.into() })
}
