//! REST của từ đồng nghĩa, dưới `/api/v1/catalog/synonyms`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::synonyms::{Synonym, SynonymService};
use crate::categories_http::version;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};

pub(super) fn routes(service: Arc<SynonymService>) -> Routes {
    routes![list_synonyms, create_synonyms, update_synonyms, delete_synonyms].with_state(service)
}

/// Words and phrases that mean the same to buyers.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SynonymsResponse {
    id: Uuid,
    #[schema(example = json!(["sofa", "couch"]))]
    terms: Vec<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the set (changes with every edit): the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl SynonymsResponse {
    pub(super) fn of(row: Synonym) -> Result<Self, Error> {
        Ok(SynonymsResponse {
            terms: row.list()?,
            version: version(row.updated_at),
            id: row.id,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }

    pub(super) fn page(page: Page<Synonym>) -> Result<Page<Self>, Error> {
        let data = page.data.into_iter().map(Self::of).collect::<Result<_, Error>>()?;
        Ok(Page { data, pagination: page.pagination })
    }
}

/// A set of synonyms.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SynonymsRequest {
    /// 2 to 20 words or phrases of at most 60 characters. Case and Vietnamese diacritics do not count. A product that has one
    /// of them in its name, summary or brand is found by all.
    #[schema(example = json!(["sofa", "couch"]))]
    terms: Vec<String>,
}

/// List the sets of search synonyms.
///
/// Requires `catalog.read`. Newest first. They hold for the whole tenant.
#[endpoint(
    get,
    path = "/synonyms",
    permission = "catalog.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of sets.", body = Page<SynonymsResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_synonyms(
    State(service): State<Arc<SynonymService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<SynonymsResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    SynonymsResponse::page(service.list(&tenant, &principal, &request).await?)
}

/// Add a set of search synonyms.
///
/// Requires `catalog.manage` for the whole tenant. The website finds products by them within a minute or so. Retry safely with an
/// `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/synonyms",
    permission = "catalog.manage",
    request_body = SynonymsRequest,
    responses(
        (status = 201, description = "Created.", body = Data<SynonymsResponse>),
        (status = 409, description = "There are too many sets; code `catalog.synonyms_full`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_synonyms(
    State(service): State<Arc<SynonymService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<SynonymsRequest>,
) -> Result<Created<SynonymsResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let row = service.create(&tenant, &principal, &input.terms).await?;
    Ok(Created::new(format!("/catalog/synonyms/{}", row.id), SynonymsResponse::of(row)?))
}

/// Replace a set of search synonyms.
///
/// Requires `catalog.manage` for the whole tenant and the `If-Match` header.
#[endpoint(
    put,
    path = "/synonyms/{id}",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the set."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = SynonymsRequest,
    responses(
        (status = 200, description = "The set after the change.", body = Data<SynonymsResponse>, etag),
        (status = 404, description = "No set with this id; code `catalog.synonym_not_found`.", body = Problem),
        (status = 412, description = "The set changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_synonyms(
    State(service): State<Arc<SynonymService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SynonymsRequest>,
) -> Result<Tagged<SynonymsResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    let row = service.update(&tenant, &principal, id, &input.terms, expected).await?;
    Ok(Tagged { version: row.updated_at, data: SynonymsResponse::of(row)? })
}

/// Delete a set of search synonyms.
///
/// Requires `catalog.manage` for the whole tenant and the `If-Match` header.
#[endpoint(
    delete,
    path = "/synonyms/{id}",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the set."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No set with this id; code `catalog.synonym_not_found`.", body = Problem),
        (status = 412, description = "The set changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_synonyms(
    State(service): State<Arc<SynonymService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    service.delete(&tenant, &principal, id, if_match.required()?).await?;
    Ok(NoContent)
}
