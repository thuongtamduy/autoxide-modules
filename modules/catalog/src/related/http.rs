//! Endpoint REST của gợi ý mua kèm, dưới `/api/v1/catalog`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Related, RelatedChanges};
use crate::ai_label;
use crate::permissions::{CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products::ProductService;
use crate::products_dto::ProductResponse;
use crate::products_edit::Edit;
use crate::products_http::tagged;

pub(crate) fn routes(service: Arc<ProductService>) -> Routes {
    routes![set_related_products].with_state(service)
}

/// The products suggested next to a product.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RelatedResponse {
    /// Ids of the products bought together with it, in display order.
    goes_with: Vec<Uuid>,
    /// Ids of the products that could replace it, in display order.
    similar: Vec<Uuid>,
}

impl From<Related> for RelatedResponse {
    fn from(related: Related) -> Self {
        RelatedResponse { goes_with: related.goes_with, similar: related.similar }
    }
}

/// New suggestions; a list you leave out stays as it is.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetRelatedRequest {
    /// Products bought together with it (accessories, refills), at most 30, in display order. Replaces the whole list.
    goes_with: Option<Vec<Uuid>>,
    /// Products that could replace it, at most 30, in display order. Replaces the whole list.
    similar: Option<Vec<Uuid>>,
}

/// Set the products suggested next to a product.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. They are products of the same unit or of units above it. The website
/// shows only those it sells; the others come back by themselves when they are sold again. It works one way: suggesting B
/// next to A does not suggest A next to B.
#[endpoint(
    put,
    path = "/products/{id}/related",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = SetRelatedRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_related_products(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetRelatedRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let changes = RelatedChanges { goes_with: input.goes_with, similar: input.similar };
    Ok(tagged(service.edit(&tenant, &principal, id, Edit::Related(changes), expected).await?))
}
