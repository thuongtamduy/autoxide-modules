//! Endpoint REST của nhãn thuế, dưới `/api/v1/catalog`. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, Query, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ai_label;
use crate::categories_http::version;
use crate::permissions::{CATALOG_READ, CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products::{ProductFull, ProductService};

pub(super) fn routes(service: Arc<ProductService>) -> Routes {
    routes![list_tax_categories, change_tax_categories].with_state(service)
}

/// One rate of a tax category and the days it applies.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TaxRateResponse {
    /// A percentage, `not_subject` (outside the tax) or `not_declared` (neither declared nor paid by the seller).
    #[schema(example = "8%")]
    rate: String,
    /// First day.
    effective_from: Date,
    /// Last day, included; `null`: no end is known.
    effective_to: Option<Date>,
    /// The law, article and clause, in Vietnamese.
    basis: String,
}

/// A tax category a product can have.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TaxCategoryResponse {
    /// Send it as `tax_category` of a product.
    #[schema(example = "vat.standard_reducible")]
    code: String,
    /// The rate on the day `on`; `null`: none on that day.
    #[schema(example = "8%")]
    rate: Option<String>,
    /// All its rates, oldest first: a change known in advance is already there.
    rates: Vec<TaxRateResponse>,
}

/// The tax categories.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TaxCategoriesResponse {
    /// The calendar day (Vietnam) `rate` is for.
    on: Date,
    /// A product can only get one of these. `false` on a server that does not follow Vietnamese law: then any label goes.
    enforced: bool,
    categories: Vec<TaxCategoryResponse>,
}

impl TaxCategoriesResponse {
    pub(super) async fn of(
        service: &ProductService,
        tenant: &TenantContext,
        on: Option<Date>,
    ) -> Result<Self, Error> {
        let on = on.map_or_else(|| super::day_of(Timestamp::now()), Ok)?;
        let categories = super::categories()?.into_iter().map(|category| {
            let covers = |from: Date, to: Option<Date>| from <= on && to.is_none_or(|to| on <= to);
            let now =
                category.rules.iter().find(|rule| covers(rule.effective_from, rule.effective_to));
            TaxCategoryResponse {
                code: category.code.to_owned(),
                rate: now.map(|rule| rule.treatment.to_string()),
                rates: category
                    .rules
                    .iter()
                    .map(|rule| TaxRateResponse {
                        rate: rule.treatment.to_string(),
                        effective_from: rule.effective_from,
                        effective_to: rule.effective_to,
                        basis: rule.basis.clone(),
                    })
                    .collect(),
            }
        });
        Ok(TaxCategoriesResponse {
            on,
            enforced: service.shops.of(tenant).await?.law,
            categories: categories.collect(),
        })
    }
}

/// Which day.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct TaxCategoryQuery {
    /// The rates of this day. Omitted: today in Vietnam.
    on: Option<Date>,
}

/// Products to give another tax category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeTaxCategoriesRequest {
    /// 1 to 100 products: all of them change or none.
    product_ids: Vec<Uuid>,
    /// The tax category you think they have, empty for none: when one has another, nothing changes (`catalog.tax_category_moved`).
    /// Omitted: whatever they have.
    #[schema(example = "vat.standard")]
    from: Option<String>,
    /// Their new tax category, one of `GET /catalog/tax-categories`.
    #[schema(example = "vat.standard_reducible")]
    to: String,
}

/// A product after its tax category changed.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TaxedProductResponse {
    id: Uuid,
    tax_category: Option<String>,
    /// Version of the product: the `ETag` of the product, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

/// The products after the change.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TaxCategoriesChangedResponse {
    /// Ordered by id.
    products: Vec<TaxedProductResponse>,
}

impl From<Vec<ProductFull>> for TaxCategoriesChangedResponse {
    fn from(products: Vec<ProductFull>) -> Self {
        let products = products.into_iter().map(|full| TaxedProductResponse {
            id: full.product.id,
            version: version(full.product.updated_at),
            tax_category: full.product.tax_category,
        });
        TaxCategoriesChangedResponse { products: products.collect() }
    }
}

/// List the tax categories a product can have, with their rates.
///
/// Requires `catalog.read`. The rates of Vietnamese VAT by day. What tax a sale really bears depends on the day the tax arises
/// (delivery; for a service, the payment when it comes first), not on the day a price is shown or an order is placed.
#[endpoint(
    get,
    path = "/tax-categories",
    permission = "catalog.read",
    params(TaxCategoryQuery),
    responses(
        (status = 200, description = "The tax categories.", body = Data<TaxCategoriesResponse>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_tax_categories(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<TaxCategoryQuery>,
) -> Result<Data<TaxCategoriesResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    Ok(Data { data: TaxCategoriesResponse::of(&service, &tenant, query.on).await? })
}

/// Give many products another tax category.
///
/// Requires `catalog.write` (or `catalog.write_own` for products you created yourself that have never been on sale). For the temporary cut
/// of Vietnamese VAT: every good taxed at 10% gets it EXCEPT those the decree excludes (telecoms, finance, metals, goods under excise
/// tax…). List the products with `GET /catalog/products?tax_category=vat.standard`, leave out the excluded ones, and move the rest to
/// `vat.standard_reducible`. Nothing here can tell which goods are excluded. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/tax-category-changes",
    permission = ["catalog.write", "catalog.write_own"],
    request_body = ChangeTaxCategoriesRequest,
    responses(
        (status = 200, description = "The products after the change.", body = Data<TaxCategoriesChangedResponse>),
        (status = 404, description = "No product with one of the ids; code `catalog.product_not_found`. Nothing was changed.", body = Problem),
        (status = 409, description = "A product has another tax category than `from`; code `catalog.tax_category_moved`. Nothing was changed.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn change_tax_categories(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ChangeTaxCategoriesRequest>,
) -> Result<Data<TaxCategoriesChangedResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let (ids, from) = (&input.product_ids, input.from.as_deref());
    let changed = service.change_tax_category(&tenant, &principal, ids, from, &input.to).await?;
    Ok(Data { data: changed.into() })
}
