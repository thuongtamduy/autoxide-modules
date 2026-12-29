//! Soạn, sửa, xoá chương trình, và phần pháp lý của nó.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::views::{BasisResponse, FindingResponse, ProgramRequest, ProgramResponse};
use crate::entity::Program;
use crate::law;
use crate::permissions::{PROMOTIONS_PUBLISH, PROMOTIONS_READ, PROMOTIONS_WRITE};
use crate::programs::legal::{Finding, LegalInput};
use crate::programs::service::ProgramFilter;
use crate::service::PromotionService;

pub(super) fn routes(service: Arc<PromotionService>) -> Routes {
    routes![
        list_programs,
        create_program,
        get_program,
        update_program,
        delete_program,
        declare_program_legal,
        check_program
    ]
    .with_state(service)
}

/// Which promotions to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ProgramListQuery {
    /// Only those of exactly this unit of the organization tree.
    org_id: Option<Uuid>,
    /// `draft`, `active`, `paused` or `ended`.
    status: Option<String>,
    /// Only those that hold at some moment from here on.
    from: Option<Timestamp>,
    /// Only those that hold at some moment before.
    to: Option<Timestamp>,
    /// Words of the name or title, accents optional.
    q: Option<String>,
}

/// A new promotion.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateProgramRequest {
    /// Unit of the organization tree; omitted: your only unit. It cannot be changed later.
    pub(crate) org_id: Option<Uuid>,
    #[schema(inline)]
    pub(crate) program: ProgramRequest,
}

/// The promotion as it should be; it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateProgramRequest {
    #[schema(inline)]
    pub(crate) program: ProgramRequest,
}

/// What the shop declares about the law. It replaces what was declared before.
#[derive(Debug, Serialize, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeclareProgramLegalRequest {
    /// Why it may give more than the usual limit: `none` (default), `concentrated_period`, `official_program`, `fresh_food`, `price_stabilisation`, `closing_down` or
    /// `gift_at_cost`; its check lists what each one means.
    #[schema(example = "concentrated_period")]
    exemption: Option<String>,
    /// The document for that: number and date of the decision, the invoice of the gift… At most 300 characters.
    exemption_reference: Option<String>,
    /// The day the authorities were notified, when the law asks for it or you did it anyway.
    notified_on: Option<Date>,
    /// Number of that notice, at most 200 characters.
    notice_reference: Option<String>,
}

impl From<DeclareProgramLegalRequest> for LegalInput {
    fn from(input: DeclareProgramLegalRequest) -> Self {
        LegalInput {
            exemption: input.exemption,
            exemption_reference: input.exemption_reference,
            notified_on: input.notified_on,
            notice_reference: input.notice_reference,
        }
    }
}

/// A reason the law gives for exceeding the usual limit.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ExemptionResponse {
    /// Send it as `exemption`.
    code: String,
    /// Whether `exemption_reference` is required.
    needs_reference: bool,
    /// `true`: only on the days of `periods`.
    within_periods: bool,
    basis: BasisResponse,
}

/// Days on which a concentrated promotion may go up to 100%.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LegalPeriodResponse {
    /// First day.
    #[schema(example = "2027-01-07")]
    from: String,
    /// Last day, included.
    #[schema(example = "2027-02-05")]
    to: String,
    basis: BasisResponse,
}

/// Whether a promotion can be turned on, and what the law says about it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProgramCheckResponse {
    /// Nothing stands in the way.
    ready: bool,
    /// What blocks first.
    findings: Vec<FindingResponse>,
    /// Reasons to exceed the usual limit that can be declared; empty on a server that does not follow Vietnamese law.
    exemptions: Vec<ExemptionResponse>,
    periods: Vec<LegalPeriodResponse>,
    /// What the law says about stopping it before the end buyers were told.
    early_stop: Option<BasisResponse>,
    /// When the law in this program was last looked through.
    #[schema(example = "2026-12-26")]
    law_reviewed_on: Option<String>,
}

impl ProgramCheckResponse {
    pub(crate) fn of(service: &PromotionService, found: Vec<Finding>) -> Result<Self, Error> {
        let ready = !found.iter().any(|one| one.blocks);
        let findings = found.into_iter().map(TryInto::try_into).collect::<Result<_, Error>>()?;
        if !service.config.law {
            return Ok(ProgramCheckResponse {
                ready,
                findings,
                exemptions: Vec::new(),
                periods: Vec::new(),
                early_stop: None,
                law_reviewed_on: None,
            });
        }
        let pack = law::pack()?;
        let exemptions = pack.exemptions.iter().map(|one| {
            Ok(ExemptionResponse {
                code: one.code.clone(),
                needs_reference: one.needs_reference,
                within_periods: one.within_periods,
                basis: BasisResponse::of(&one.basis)?,
            })
        });
        let periods = pack.periods.iter().map(|one| {
            Ok(LegalPeriodResponse {
                from: one.from().to_owned(),
                to: one.to().to_owned(),
                basis: BasisResponse::of(&one.basis)?,
            })
        });
        Ok(ProgramCheckResponse {
            ready,
            findings,
            exemptions: exemptions.collect::<Result<_, Error>>()?,
            periods: periods.collect::<Result<_, Error>>()?,
            early_stop: Some(BasisResponse::of(&pack.duties.early_stop)?),
            law_reviewed_on: Some(pack.reviewed.clone()),
        })
    }
}

pub(super) fn tagged(row: Program) -> Result<Tagged<ProgramResponse>, Error> {
    Ok(Tagged { version: row.updated_at, data: row.try_into()? })
}

/// Một trang, mỗi dòng đổi sang JSON của nó.
pub(crate) fn page_of<T, U: TryFrom<T, Error = Error>>(page: Page<T>) -> Result<Page<U>, Error> {
    let mut failed = None;
    let page = page.map(|row| U::try_from(row).map_err(|error| failed = Some(error)).ok());
    match failed {
        Some(error) => Err(error),
        None => Ok(Page {
            data: page.data.into_iter().flatten().collect(),
            pagination: page.pagination,
        }),
    }
}

/// List promotions.
///
/// Requires `promotions.read`; its scope decides which units count. Newest first unless `order=asc`. For what holds at a store, also from the units above it, see
/// `GET /promotions/units/{org_id}/programs`.
#[endpoint(
    get,
    path = "/programs",
    permission = "promotions.read",
    params(ProgramListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of promotions.", body = Page<ProgramResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_programs(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ProgramListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ProgramResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    let page = PageRequest::try_from(page)?;
    let ProgramListQuery { org_id, status, from, to, q } = query;
    let filter = ProgramFilter { org_id, status, from, to, q };
    page_of(service.list_programs(&tenant, &principal, &filter, &page).await?)
}

/// Draft a promotion.
///
/// Requires `promotions.write` at its unit. Nothing happens for buyers until somebody turns it on. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/programs",
    permission = "promotions.write",
    request_body = CreateProgramRequest,
    responses(
        (status = 201, description = "Created as a draft.", body = Data<ProgramResponse>),
        (status = 422, description = "A value is invalid, or names goods this unit cannot sell; see `errors`.", body = Problem),
    )
)]
async fn create_program(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateProgramRequest>,
) -> Result<Created<ProgramResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_WRITE)?;
    let (org, program) = (input.org_id, input.program.into());
    let row = service.create_program(&tenant, &principal, org, program).await?;
    Ok(Created::new(format!("/promotions/programs/{}", row.id), row.try_into()?))
}

/// Get a promotion.
///
/// Requires `promotions.read` at its unit.
#[endpoint(
    get,
    path = "/programs/{id}",
    permission = "promotions.read",
    params(("id" = Uuid, Path, description = "Id of the promotion.")),
    responses(
        (status = 200, description = "The promotion.", body = Data<ProgramResponse>, etag),
        (status = 404, description = "Nothing with this id; code `promotions.program_not_found`.", body = Problem),
    )
)]
async fn get_program(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<ProgramResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    tagged(service.get_program(&tenant, &principal, id).await?)
}

/// Change a promotion.
///
/// Requires `promotions.write` at its unit and the `If-Match` header. Only while it is a draft or paused. Orders that already have it keep what they got. A notice to
/// the authorities recorded for the old content is taken off.
#[endpoint(
    put,
    path = "/programs/{id}",
    permission = "promotions.write",
    params(("id" = Uuid, Path, description = "Id of the promotion."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateProgramRequest,
    responses(
        (status = 200, description = "The promotion after the change.", body = Data<ProgramResponse>, etag),
        (status = 404, description = "Nothing with this id; code `promotions.program_not_found`.", body = Problem),
        (status = 409, description = "It is turned on (`promotions.program_running`) or over (`promotions.program_finished`).", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid, or names goods this unit cannot sell; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_program(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateProgramRequest>,
) -> Result<Tagged<ProgramResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_WRITE)?;
    let expected = if_match.required()?;
    let program = input.program.into();
    tagged(service.update_program(&tenant, &principal, id, program, expected).await?)
}

/// Delete a promotion.
///
/// Requires `promotions.write` at its unit and the `If-Match` header. Only one that was never turned on, with its codes.
#[endpoint(
    delete,
    path = "/programs/{id}",
    permission = "promotions.write",
    params(("id" = Uuid, Path, description = "Id of the promotion."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "Nothing with this id; code `promotions.program_not_found`.", body = Problem),
        (status = 409, description = "It was turned on once; code `promotions.program_was_active`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_program(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&PROMOTIONS_WRITE)?;
    let expected = if_match.required()?;
    service.delete_program(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// Declare why a promotion may exceed the limit, and what the authorities were told.
///
/// Requires `promotions.publish` at its unit and the `If-Match` header, by a signed-in person: it is a statement of the shop, not of a program. Only while the promotion is
/// a draft or paused. `gift_at_cost` is compared with what `inventory` says the gift cost, so declaring it for a gift also requires `inventory.costs.read` at the root unit
/// and every unit below it, and gifts named one by one. This server files
/// nothing with the authorities.
#[endpoint(
    put,
    path = "/programs/{id}/legal",
    permission = "promotions.publish",
    params(("id" = Uuid, Path, description = "Id of the promotion."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = DeclareProgramLegalRequest,
    responses(
        (status = 200, description = "The promotion after the change.", body = Data<ProgramResponse>, etag),
        (status = 403, description = "Not a signed-in person; code `promotions.person_required`. Or you may not see costs at every unit; code `promotions.costs_of_all_units_needed`.", body = Problem),
        (status = 404, description = "Nothing with this id; code `promotions.program_not_found`.", body = Problem),
        (status = 409, description = "It is turned on (`promotions.program_running`) or over (`promotions.program_finished`).", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn declare_program_legal(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<DeclareProgramLegalRequest>,
) -> Result<Tagged<ProgramResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_PUBLISH)?;
    let expected = if_match.required()?;
    tagged(service.record_legal(&tenant, &principal, id, input.into(), expected).await?)
}

/// Check whether a promotion can be turned on.
///
/// Requires `promotions.read` at its unit. Says what is missing and on what legal basis, and which exemptions the law has. It looks at the promotion itself; the limit on each item
/// is kept again for every order, on its real price.
#[endpoint(
    get,
    path = "/programs/{id}/check",
    permission = "promotions.read",
    params(("id" = Uuid, Path, description = "Id of the promotion.")),
    responses(
        (status = 200, description = "What stands in the way, and what to look at.", body = Data<ProgramCheckResponse>),
        (status = 404, description = "Nothing with this id; code `promotions.program_not_found`.", body = Problem),
    )
)]
async fn check_program(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ProgramCheckResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    let (_, found) = service.check_program(&tenant, &principal, id).await?;
    Ok(Data { data: ProgramCheckResponse::of(&service, found)? })
}
