//! Còn hàng hay không, cho website: không cần đăng nhập, không nói con số nào.
//!
//! Chỉ trả lời về hàng mà website đó đang bán: hàng nháp, đã ẩn, của chi nhánh khác thì vắng mặt trong câu trả lời, như mọi ID không có thật.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, PublicCache, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, RequestDomain, TenantContext};
use content::api::{Content, SiteChoice, SiteScope};
use modules_common::scope;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::stock::ids;
use crate::api::{Availability, StockQuery};
use crate::goods::Goods;
use crate::service::InventoryService;

/// CDN giữ câu trả lời tối đa chừng này: "còn hàng" cũ một chút thì lúc đặt hàng vẫn kiểm lại.
const FRESH_SECONDS: u32 = 30;

pub(crate) struct PublicStock {
    pub(crate) service: Arc<InventoryService>,
    pub(crate) content: Arc<dyn Content>,
}

pub(crate) fn routes(state: Arc<PublicStock>) -> Routes {
    routes![get_public_availability].with_state(state)
}

/// Whose stock to ask for.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicAvailabilityQuery {
    /// Ids of variants, separated by commas, at most 500.
    #[param(example = "01981f6e-7a00-7000-8000-000000000001")]
    variant_ids: String,
    /// Key of the website (tenant setting `content.sites`). Omitted: the website of the domain the request came through, when that domain is
    /// attached to a unit; else the whole tenant.
    site: Option<String>,
}

/// Whether a variant can be bought.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PublicAvailabilityResponse {
    variant_id: Uuid,
    /// `in_stock`, `low_stock` (only a few left), `backorder` (can be ordered, not here yet) or `out_of_stock`.
    #[schema(example = "in_stock")]
    status: &'static str,
}

fn status(one: &Availability) -> &'static str {
    if one.tracked && one.available == 0 && one.backorder {
        "backorder"
    } else {
        one.level.as_str()
    }
}

impl PublicStock {
    async fn read(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        variant_ids: &[Uuid],
    ) -> Result<Vec<PublicAvailabilityResponse>, Error> {
        // Website của một nút thấy hàng của nút đó và các nút trên; website của cả khách thấy mọi hàng, bán từ kho phục vụ nút gốc.
        let (org_id, units) = match self.content.site(tenant, site).await? {
            SiteScope::Tenant(_) => (scope::root(tenant), None),
            SiteScope::Units(site) => (site.org_id, Some(site.units)),
            SiteScope::Unknown => {
                return Err(Error::not_found(
                    "inventory.site_not_found",
                    "There is no such website.",
                ));
            }
        };
        let catalog = self.service.catalog.as_ref();
        let goods = Goods::load(catalog, tenant, variant_ids.iter().copied()).await?;
        let shown = |id: &Uuid| {
            goods.get(*id).is_some_and(|info| {
                info.sellable
                    && !info.restricted
                    && units.as_ref().is_none_or(|units| units.contains(&info.org_id))
            })
        };
        let shown: Vec<Uuid> = variant_ids.iter().copied().filter(shown).collect();
        let query = StockQuery::new(OrgId::from_uuid(org_id), &shown);
        let found = self.service.available_at(tenant, query).await?;
        let answers = found.iter().map(|one| PublicAvailabilityResponse {
            variant_id: one.variant_id,
            status: status(one),
        });
        Ok(answers.collect())
    }
}

/// Get whether variants can be bought.
///
/// No sign-in needed. For product pages: it says whether, never how many. Variants this website does not sell are left out. A moment old at
/// most: the order checks again. Answers carry `Cache-Control` for shared caches.
#[endpoint(
    get,
    path = "/public/availability",
    public,
    params(PublicAvailabilityQuery),
    responses(
        (status = 200, description = "One entry for each variant on sale, by id.", body = Data<Vec<PublicAvailabilityResponse>>),
        (status = 404, description = "There is no such website; code `inventory.site_not_found`.", body = Problem),
        (status = 422, description = "A parameter is missing or invalid; see `errors`.", body = Problem),
    )
)]
async fn get_public_availability(
    State(state): State<Arc<PublicStock>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<PublicAvailabilityQuery>,
) -> Result<PublicCache<Data<Vec<PublicAvailabilityResponse>>>, Error> {
    let ids = ids(&query.variant_ids)?;
    let site = SiteChoice::of(query.site.as_deref(), &domain);
    let data = state.read(&tenant, site, &ids).await?;
    Ok(PublicCache::new(Data { data }, FRESH_SECONDS))
}
