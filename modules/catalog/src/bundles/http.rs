//! Endpoint REST của combo, dưới `/api/v1/catalog`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::service::BundleFilter;
use super::{Component, ComponentInput};
use crate::ai_label;
use crate::permissions::{CATALOG_READ, CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products::ProductService;
use crate::products_dto::{ProductResponse, ProductSummary};
use crate::products_edit::Edit;
use crate::products_http::tagged;

pub(crate) fn routes(service: Arc<ProductService>) -> Routes {
    routes![list_bundles, set_bundle_components].with_state(service)
}

/// What a variant of a bundle contains.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ComponentResponse {
    /// The variant contained.
    variant_id: Uuid,
    /// How many of it one bundle has.
    #[schema(example = 2)]
    quantity: i32,
    /// Its product; `null` when the variant no longer exists: replace it, the bundle cannot be sold like this.
    product_id: Option<Uuid>,
    /// Its SKU; `null` when the variant no longer exists.
    sku: Option<String>,
    /// Its product is on sale and it is active. When `false`, nobody can buy the bundle.
    sellable: bool,
}

impl ComponentResponse {
    /// Các thành phần của biến thể `variant_id`, theo thứ tự đã đặt.
    pub(crate) fn of(components: &[Component], variant_id: Uuid) -> Vec<Self> {
        let own = components.iter().filter(|one| one.row.variant_id == variant_id);
        let own = own.map(|one| ComponentResponse {
            variant_id: one.row.component_id,
            quantity: one.row.quantity,
            product_id: one.part.as_ref().map(|part| part.product_id),
            sku: one.part.as_ref().map(|part| part.sku.clone()),
            sellable: one.sellable(),
        });
        own.collect()
    }
}

/// A component, as you send it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ComponentRequest {
    /// A variant of another product, of the unit of the bundle or of one above it. Not a variant of a bundle.
    variant_id: Uuid,
    /// How many of it one bundle has, 1 to 1000. Omitted: 1.
    #[serde(default = "one")]
    quantity: i32,
}

fn one() -> i32 {
    1
}

/// The components of a variant of a bundle.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetComponentsRequest {
    /// At most 20, in display order. Replaces the whole list; an empty list removes them all.
    components: Vec<ComponentRequest>,
}

/// Which bundles to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct BundleListQuery {
    /// Only bundles that contain a variant of this product: look here before you stop selling it.
    product_id: Option<Uuid>,
    /// `true`: only bundles on sale that have a variant nobody can buy now, because a component is not sold.
    #[serde(default)]
    unavailable: bool,
}

/// List bundles.
///
/// Requires `catalog.read`. Newest first unless `order=asc`. Bundles in the trash are not listed.
#[endpoint(
    get,
    path = "/bundles",
    permission = "catalog.read",
    params(BundleListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of bundles.", body = Page<ProductSummary>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_bundles(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<BundleListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ProductSummary>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    let filter = BundleFilter { product_id: filter.product_id, unavailable: filter.unavailable };
    let page = service.list_bundles(&tenant, &principal, &filter, &request).await?;
    Ok(page.map(ProductSummary::from))
}

/// Set what a variant of a bundle contains.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. Only for a product of the kind `bundle`. The price of the bundle is
/// its own: it is not made from those of the components. A bundle on sale takes only components that are on sale; when one
/// stops being sold later, nobody can buy the bundle until it is sold again or you replace it.
#[endpoint(
    put,
    path = "/products/{id}/variants/{variant_id}/components",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the bundle."), ("variant_id" = Uuid, Path, description = "Id of the variant of the bundle."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = SetComponentsRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), or it has no such variant (`catalog.variant_not_found`).", body = Problem),
        (status = 409, description = "The product is not a bundle (`catalog.not_a_bundle`), or it is on sale and would no longer be fit for it (`catalog.not_ready`, see `errors`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_bundle_components(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetComponentsRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let components = input.components.into_iter();
    let components = components
        .map(|one| ComponentInput { variant_id: one.variant_id, quantity: one.quantity })
        .collect();
    let edit = Edit::Components(variant_id, components);
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}
