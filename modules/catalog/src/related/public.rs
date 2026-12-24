//! Gợi ý mua kèm trên website.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use serde::{Deserialize, Serialize};

use super::{Related, of_product};
use crate::entity::Product;
use crate::public::{Listing, PublicService, View};
use crate::public_http::{
    Public, PublicProductSummary, PublicQuery, answer_until, summaries, view,
};

pub(crate) fn routes(service: Arc<PublicService>) -> Routes {
    routes![public_related_products].with_state(service)
}

/// What to suggest next to a product.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicRelatedResponse {
    /// Products bought together with it, in the order the seller chose; at most 30.
    goes_with: Vec<PublicProductSummary>,
    /// Products that could replace it, in the order the seller chose; at most 30.
    similar: Vec<PublicProductSummary>,
}

impl PublicService {
    /// Hai danh sách của sản phẩm ở `slug`, và các sản phẩm trong đó mà website đang bán (không theo thứ tự).
    async fn related(
        &self,
        tenant: &TenantContext,
        view: &View,
        slug: &str,
    ) -> Result<(Related, Listing), Error> {
        let read = tenant.db().read();
        let product = self.found(&read, view, slug).await?;
        let related = of_product(&read, product.id).await?;
        let ids = related.goes_with.iter().chain(&related.similar).copied();
        let ids: std::collections::BTreeSet<_> = ids.collect();
        if ids.is_empty() {
            return Ok((related, Listing::default()));
        }
        let find = read.find::<Product>().filter(view.on_sale(&read, None, &[]));
        let rows = find.filter(Product::ID.is_in(ids)).all().await?;
        let listing = self.listing(&read, view, rows).await?;
        Ok((related, listing))
    }
}

/// List what to suggest next to a product.
///
/// No sign-in needed. For the product with this slug in the language asked for. Only products the website sells. Answers
/// carry `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/products/{slug}/related",
    public,
    params(("slug" = String, Path, description = "Slug of the product in the language asked for."), PublicQuery),
    responses(
        (status = 200, description = "The suggestions.", body = Data<PublicRelatedResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "No product with a page has this slug here (`catalog.public_product_not_found`), or the website does not have this language (`catalog.public_locale_not_found`) or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 451, description = "It is hidden for legal reasons; code `catalog.public_restricted`.", body = Problem),
        (status = 422, description = "A parameter is missing; see `errors`.", body = Problem),
    )
)]
async fn public_related_products(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(slug): Path<String>,
    Query(query): Query<PublicQuery>,
) -> Public<Data<PublicRelatedResponse>> {
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        let (related, listing) = service.related(&tenant, &view, &slug).await?;
        let shown = summaries(&service, &tenant, &view, &listing).await?;
        let pick = |ids: &[uuid::Uuid]| -> Vec<PublicProductSummary> {
            ids.iter().filter_map(|id| shown.iter().find(|one| one.id() == *id).cloned()).collect()
        };
        let data = PublicRelatedResponse {
            goes_with: pick(&related.goes_with),
            similar: pick(&related.similar),
        };
        Ok((Data { data }, listing.prices.next_change))
    };
    answer_until(found.await)
}
