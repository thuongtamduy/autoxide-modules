//! Mã giảm giá và các lần sinh mã hàng loạt. Câu trả lời có mã nên không cho giữ lại (`NoStore`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, NoStore, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::batches::BatchInput;
use crate::codes::{CodeFilter, CodeTerms};
use crate::entity::{Batch, Code};
use crate::permissions::{CODES_MANAGE, CODES_READ, PROMOTIONS_READ};
use crate::service::PromotionService;

pub(super) fn routes(service: Arc<PromotionService>) -> Routes {
    routes![
        list_codes,
        create_code,
        search_code,
        get_code,
        update_code,
        remove_code,
        list_code_batches,
        create_code_batch,
        get_code_batch
    ]
    .with_state(service)
}

/// Which codes to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CodeListQuery {
    /// Only codes of this promotion.
    program_id: Option<Uuid>,
    /// Only codes made in this batch.
    batch_id: Option<Uuid>,
    /// `true`: only codes that are on; `false`: only those turned off.
    active: Option<bool>,
    /// `true`: only codes some order uses; `false`: only those no order uses.
    used: Option<bool>,
}

/// How often a code works, and until when. Its promotion has limits of its own; the lower one counts.
#[derive(Debug, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodeTermsRequest {
    /// How many orders may use it; `1` for a code that works once. Omitted: no limit of its own, a code to share with everybody.
    #[schema(minimum = 1, example = 1)]
    max_uses: Option<i64>,
    /// How many orders of one buyer may use it; buyers have to be signed in then.
    #[schema(minimum = 1)]
    max_uses_per_buyer: Option<i64>,
    /// It no longer works from this moment. Omitted: as the promotion.
    expires_at: Option<Timestamp>,
    /// Default `true`.
    active: Option<bool>,
    /// For staff only, at most 200 characters.
    note: Option<String>,
}

impl From<CodeTermsRequest> for CodeTerms {
    fn from(input: CodeTermsRequest) -> Self {
        CodeTerms {
            max_uses: input.max_uses,
            max_uses_per_buyer: input.max_uses_per_buyer,
            expires_at: input.expires_at,
            active: input.active.unwrap_or(true),
            note: input.note,
        }
    }
}

/// A new code, chosen by you. For codes nobody can guess, make a batch.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCodeRequest {
    /// The promotion it opens; its `trigger` has to be `code`.
    pub(crate) program_id: Uuid,
    /// 3 to 40 letters A to Z and digits. Spaces, dashes and case do not matter, here and when buyers type it. Once in the whole organization.
    #[schema(example = "TET2027")]
    pub(crate) code: String,
    #[schema(inline)]
    pub(crate) terms: CodeTermsRequest,
}

/// What to change; it replaces what is there. The code itself stays.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCodeRequest {
    #[schema(inline)]
    pub(crate) terms: CodeTermsRequest,
}

/// The code to look for.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchCodeRequest {
    /// As the buyer reads it out: spaces, dashes and case do not matter.
    #[validate(length(max = 100))]
    #[schema(example = "tet 2027")]
    pub(crate) code: String,
}

/// A discount code. Whoever has it can use it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CodeResponse {
    id: Uuid,
    program_id: Uuid,
    batch_id: Option<Uuid>,
    /// `null` when the code was removed, or when you may add and change codes but not read them.
    #[schema(example = "TET2027")]
    code: Option<String>,
    max_uses: Option<i64>,
    max_uses_per_buyer: Option<i64>,
    /// Orders that use it and were not cancelled.
    used_count: i64,
    expires_at: Option<Timestamp>,
    active: bool,
    note: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the code: the `ETag` of the REST responses, without quotes. Orders that use it do not change it.
    version: String,
}

impl From<Code> for CodeResponse {
    fn from(row: Code) -> Self {
        CodeResponse {
            version: version_string(row.updated_at),
            id: row.id,
            program_id: row.program_id,
            batch_id: row.batch_id,
            code: Some(row.code).filter(|text| !text.starts_with('-')),
            max_uses: row.max_uses,
            max_uses_per_buyer: row.max_uses_per_buyer,
            used_count: row.used_count,
            expires_at: row.expires_at,
            active: row.active,
            note: row.note,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl CodeResponse {
    /// Không kèm mã khi người gọi không được đọc mã.
    pub(crate) fn shown(row: Code, may_read: bool) -> Self {
        let answer = CodeResponse::from(row);
        CodeResponse { code: answer.code.filter(|_| may_read), ..answer }
    }
}

/// Many random codes at once.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCodeBatchRequest {
    /// The promotion they open; its `trigger` has to be `code`.
    program_id: Uuid,
    /// Your own key of this batch, 1 to 100 letters, digits, `-`, `_`, `.` and `:`. Sending the same again gives the same batch, never more codes.
    #[schema(example = "letter-2027-01")]
    key: String,
    #[schema(minimum = 1, maximum = 100000, example = 500)]
    quantity: i64,
    /// What every code starts with: at most 12 letters A to Z and digits.
    #[schema(example = "TET")]
    prefix: Option<String>,
    /// Random characters after the prefix, 10 to 20. Default 12.
    #[schema(minimum = 10, maximum = 20)]
    length: Option<i32>,
    /// How many orders may use each code. Default 1.
    #[schema(minimum = 1)]
    max_uses: Option<i64>,
    /// They no longer work from this moment. Omitted: as the promotion.
    expires_at: Option<Timestamp>,
}

impl From<CreateCodeBatchRequest> for BatchInput {
    fn from(input: CreateCodeBatchRequest) -> Self {
        BatchInput {
            program_id: input.program_id,
            key: input.key,
            quantity: input.quantity,
            prefix: input.prefix,
            length: input.length,
            max_uses: input.max_uses,
            expires_at: input.expires_at,
        }
    }
}

/// Which batches to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CodeBatchListQuery {
    /// Only batches of this promotion.
    program_id: Option<Uuid>,
}

/// A batch of random codes, without the codes: list or export them by `batch_id`.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CodeBatchResponse {
    id: Uuid,
    program_id: Uuid,
    key: String,
    /// How many were asked for.
    quantity: i64,
    /// How many there are by now.
    made: i64,
    /// `queued` (they are being made) or `done`; ending the promotion stops the rest.
    status: String,
    prefix: String,
    length: i32,
    max_uses: i64,
    expires_at: Option<Timestamp>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl From<Batch> for CodeBatchResponse {
    fn from(row: Batch) -> Self {
        CodeBatchResponse {
            id: row.id,
            program_id: row.program_id,
            key: row.key,
            quantity: row.wanted,
            made: row.made,
            status: row.status,
            prefix: row.prefix,
            length: row.length,
            max_uses: row.max_uses,
            expires_at: row.expires_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// List discount codes.
///
/// Requires `promotions.codes.read`; its scope decides whose promotions count. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/codes",
    permission = "promotions.codes.read",
    params(CodeListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of codes.", body = Page<CodeResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_codes(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<CodeListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<NoStore<Page<CodeResponse>>, Error> {
    principal.may_attempt(&CODES_READ)?;
    let page = PageRequest::try_from(page)?;
    let CodeListQuery { program_id, batch_id, active, used } = query;
    let filter = CodeFilter { program_id, batch_id, active, used };
    let found = service.list_codes(&tenant, &principal, &filter, &page).await?;
    Ok(NoStore(found.map(Into::into)))
}

/// Add a discount code.
///
/// Requires `promotions.codes.manage` at the unit of its promotion. Retry safely with an `Idempotency-Key` header. An AI agent's call waits for a person's approval.
#[endpoint(
    post,
    path = "/codes",
    permission = "promotions.codes.manage", approval = "agent",
    request_body = CreateCodeRequest,
    responses(
        (status = 201, description = "Added.", body = Data<CodeResponse>),
        (status = 404, description = "No such promotion; code `promotions.program_not_found`.", body = Problem),
        (status = 409, description = "The code exists (`promotions.code_exists`), or the promotion takes none (`promotions.program_needs_no_code`, `promotions.program_finished`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_code(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateCodeRequest>,
) -> Result<Created<CodeResponse>, Error> {
    principal.may_attempt(&CODES_MANAGE)?;
    let (program, terms) = (input.program_id, input.terms.into());
    let row = service.create_code(&tenant, &principal, program, &input.code, terms).await?;
    Ok(Created::new(format!("/promotions/codes/{}", row.id), row.into()))
}

/// Look a discount code up.
///
/// Requires `promotions.codes.read`. In the body, not the address: addresses end up in access logs.
#[endpoint(
    post,
    path = "/codes/search",
    permission = "promotions.codes.read",
    request_body = SearchCodeRequest,
    responses(
        (status = 200, description = "The code.", body = Data<CodeResponse>),
        (status = 404, description = "No such code, or one of a promotion you may not see; code `promotions.code_not_found`.", body = Problem),
        (status = 422, description = "The code is too long; see `errors`.", body = Problem),
    )
)]
async fn search_code(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<SearchCodeRequest>,
) -> Result<NoStore<Data<CodeResponse>>, Error> {
    principal.may_attempt(&CODES_READ)?;
    let row = service.find_code(&tenant, &principal, &input.code).await?;
    Ok(NoStore(Data { data: row.into() }))
}

/// Get a discount code.
///
/// Requires `promotions.codes.read` at the unit of its promotion.
#[endpoint(
    get,
    path = "/codes/{id}",
    permission = "promotions.codes.read",
    params(("id" = Uuid, Path, description = "Id of the code.")),
    responses(
        (status = 200, description = "The code.", body = Data<CodeResponse>, etag),
        (status = 404, description = "Nothing with this id; code `promotions.code_not_found`.", body = Problem),
    )
)]
async fn get_code(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CodeResponse>, Error> {
    principal.may_attempt(&CODES_READ)?;
    let row = service.get_code(&tenant, &principal, id).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Change how a discount code works, or turn it off.
///
/// Requires `promotions.codes.manage` at the unit of its promotion and the `If-Match` header. Orders that use it keep their discount. An AI agent's call waits for a
/// person's approval.
#[endpoint(
    put,
    path = "/codes/{id}",
    permission = "promotions.codes.manage", approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the code."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateCodeRequest,
    responses(
        (status = 200, description = "The code after the change.", body = Data<CodeResponse>, etag),
        (status = 404, description = "Nothing with this id; code `promotions.code_not_found`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_code(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateCodeRequest>,
) -> Result<Tagged<CodeResponse>, Error> {
    principal.may_attempt(&CODES_MANAGE)?;
    let expected = if_match.required()?;
    let terms = input.terms.into();
    let row = service.update_code(&tenant, &principal, id, terms, expected).await?;
    let may_read = service.may_read_codes(&tenant, &principal, row.program_id).await?;
    Ok(Tagged { version: row.updated_at, data: CodeResponse::shown(row, may_read) })
}

/// Remove a discount code for good.
///
/// Requires `promotions.codes.manage` at the unit of its promotion and the `If-Match` header. Nobody can use it any more, and its letters are free for another promotion, also
/// when this one is over. Orders that used it keep their discount. An AI agent's call waits for a person's approval.
#[endpoint(
    delete,
    path = "/codes/{id}",
    permission = "promotions.codes.manage", approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the code."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Removed."),
        (status = 404, description = "Nothing with this id; code `promotions.code_not_found`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn remove_code(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CODES_MANAGE)?;
    service.remove_code(&tenant, &principal, id, if_match.required()?).await?;
    Ok(NoContent)
}

/// List batches of discount codes.
///
/// Requires `promotions.read`; its scope decides whose promotions count. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/code-batches",
    permission = "promotions.read",
    params(CodeBatchListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of batches.", body = Page<CodeBatchResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_code_batches(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<CodeBatchListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<CodeBatchResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    let page = PageRequest::try_from(page)?;
    let found = service.list_batches(&tenant, &principal, query.program_id, &page).await?;
    Ok(found.map(Into::into))
}

/// Make many random discount codes.
///
/// Requires `promotions.codes.manage` at the unit of the promotion. They are made in the background: read the batch until its `status` is `done`, then list or export its codes.
/// The random part cannot be guessed. Safe to send again with the same `key`. An AI agent's call waits for a person's approval.
#[endpoint(
    post,
    path = "/code-batches",
    permission = "promotions.codes.manage", approval = "agent",
    request_body = CreateCodeBatchRequest,
    responses(
        (status = 201, description = "Asked for, now or before with the same key.", body = Data<CodeBatchResponse>),
        (status = 404, description = "No such promotion; code `promotions.program_not_found`.", body = Problem),
        (status = 409, description = "The key was used for another batch (`promotions.batch_key_used`), there would be too many codes (`promotions.too_many_codes`), or the promotion takes none (`promotions.program_needs_no_code`, `promotions.program_finished`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_code_batch(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateCodeBatchRequest>,
) -> Result<Created<CodeBatchResponse>, Error> {
    principal.may_attempt(&CODES_MANAGE)?;
    let row = service.create_batch(&tenant, &principal, input.into()).await?;
    Ok(Created::new(format!("/promotions/code-batches/{}", row.id), row.into()))
}

/// Get a batch of discount codes.
///
/// Requires `promotions.read` at the unit of its promotion.
#[endpoint(
    get,
    path = "/code-batches/{id}",
    permission = "promotions.read",
    params(("id" = Uuid, Path, description = "Id of the batch.")),
    responses(
        (status = 200, description = "The batch.", body = Data<CodeBatchResponse>),
        (status = 404, description = "Nothing with this id; code `promotions.batch_not_found`.", body = Problem),
    )
)]
async fn get_code_batch(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<CodeBatchResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    let row = service.get_batch(&tenant, &principal, id).await?;
    Ok(Data { data: row.into() })
}
