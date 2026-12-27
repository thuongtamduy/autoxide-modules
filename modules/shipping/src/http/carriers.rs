//! Các hãng server này nối tới, và địa chỉ nhận tin của khách ở từng hãng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest, page_of};
use autoxide_kernel::response::Problem;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use modules_common::scope;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::errors::unit_not_found;
use crate::permissions::SHIPPING_MANAGE;
use crate::service::ShippingService;

pub(super) fn routes(service: Arc<ShippingService>) -> Routes {
    routes![list_carriers].with_state(service)
}

/// For which unit to ask.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CarrierListQuery {
    /// The unit that sells; omitted: the whole tenant.
    pub(crate) org_id: Option<Uuid>,
}

/// A carrier this server is connected to.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CarrierResponse {
    /// Use it as `carrier` of a way to deliver.
    pub name: String,
    pub title: String,
    /// The shop set up its account there, so parcels can be booked.
    pub ready: bool,
    /// Paste this address into the page of the carrier for updates. It is different for each tenant and stays the same; give it to nobody else.
    /// `null`: this carrier sends no updates, the public address of this server is not set (`AUTOXIDE_HTTP_PUBLIC_URL`), or you may not manage the
    /// whole tenant.
    pub webhook_url: Option<String>,
}

/// Phần chung của REST và tool.
pub(crate) async fn listed(
    service: &ShippingService,
    tenant: &TenantContext,
    principal: &Principal,
    org: Option<Uuid>,
    page: &PageRequest,
) -> Result<Page<CarrierResponse>, Error> {
    let org = org.unwrap_or_else(|| root_of(tenant.id()).as_uuid());
    let read = tenant.db().read_latest();
    scope::read(principal, &read, &SHIPPING_MANAGE, org, unit_not_found).await?;
    // Địa chỉ nhận tin là của cả khách thuê, không của một nhánh: chỉ người quản lý ở gốc thấy.
    let whole = scope::root(tenant);
    let whole = principal.require_at(&read, &SHIPPING_MANAGE, scope::target(whole)).await.is_ok();
    let mut rows = Vec::new();
    for carrier in service.carriers.offered(tenant).await? {
        // Một bộ nối hỏng không được che các bộ nối khác.
        let ready = carrier.ready(tenant, OrgId::from_uuid(org)).await.unwrap_or_else(|error| {
            tracing::warn!(carrier = carrier.name(), code = error.code(), "a carrier is not ready");
            false
        });
        let webhook_url = match carrier.webhook().filter(|_| whole) {
            Some(hook) => match service.webhooks.url(tenant, &hook).await {
                Ok(url) => Some(url),
                Err(error) if error.code() == "public_url_missing" => None,
                Err(error) => return Err(error),
            },
            None => None,
        };
        rows.push(CarrierResponse {
            name: carrier.name().to_owned(),
            title: carrier.title().to_owned(),
            ready,
            webhook_url,
        });
    }
    page_of(rows, |row| row.name.clone(), page)
}

/// List connected carriers.
///
/// Requires `shipping.manage` at the unit (without `org_id`: at the root unit). By name. A carrier the plan of the tenant leaves out is not listed.
#[endpoint(
    get,
    path = "/carriers",
    permission = "shipping.manage",
    params(CarrierListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of carriers; empty: this server has no connector.", body = Page<CarrierResponse>),
        (status = 404, description = "There is no such unit; code `shipping.unit_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_carriers(
    State(service): State<Arc<ShippingService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<CarrierListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<CarrierResponse>, Error> {
    principal.may_attempt(&SHIPPING_MANAGE)?;
    let page = PageRequest::try_from(page)?;
    listed(&service, &tenant, &principal, query.org_id, &page).await
}
