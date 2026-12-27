//! Phần không cần quyền: trang chính sách giao hàng, người mua xem hành trình đơn của mình, và chỗ hãng gửi tin tới. Không có tool MCP nào cho phần này.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Body, ClientInfo, Headers, NoStore, Params, Path, PublicCache, Query, Routes, Schema, State,
    ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest, page_of};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use content::api::SiteChoice;
use orders::api::BuyerProof;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::views::MyParcelsResponse;
use crate::entity::Zone;
use crate::own::{Limits, account};
use crate::service::ShippingService;
use crate::services::offered;
use crate::tariffs::{in_force, rates_of};
use crate::zones::{Area, areas_of};

/// Trang chính sách giao hàng đọc lại sau chừng này giây.
const FRESH_SECONDS: u32 = 60;
/// Tin của hãng là vài dòng chữ; một mẻ tin vẫn vừa.
const MESSAGE_BYTES: usize = 512 * 1024;

pub(crate) struct Front {
    service: Arc<ShippingService>,
    limits: Limits,
}

pub(super) fn routes(service: &Arc<ShippingService>) -> Result<Routes, Error> {
    let front = Arc::new(Front { service: service.clone(), limits: Limits::new()? });
    let hooks: Routes<Arc<Front>> = routes![receive_carrier_message];
    let hooks = hooks.body_limit(MESSAGE_BYTES).no_store();
    Ok(hooks
        .merge(routes![list_public_services, list_my_parcels, view_guest_parcels])
        .with_state(front))
}

/// Which website asks.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct SiteQuery {
    /// Key of the website (tenant setting `content.sites`). Omitted: the website of the domain the request came through, when that domain is
    /// attached to a unit; else the whole tenant.
    site: Option<String>,
}

/// A way to deliver, for the page about delivery.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicDeliveryServiceResponse {
    pub id: Uuid,
    pub name: String,
    /// `own`, `pickup` or `carrier`.
    pub kind: String,
    /// Who brings the goods; `null`: the shop itself.
    pub carrier: Option<String>,
    pub description: Option<String>,
    /// `look`: buyers may see and count the goods before they pay. `try`: they may also try them.
    pub inspection: String,
    /// Not offered for heavier orders, longer goods, or goods that cost more.
    pub max_weight_grams: Option<i64>,
    pub max_length_mm: Option<i32>,
    pub max_goods_minor: Option<i64>,
    pub currency: String,
    /// Cubic centimetres that count as one kilogram: the higher of weight and volume counts. `null`: only the weight counts.
    pub volume_divisor: Option<i32>,
    /// The places the zones of `rates` stand for.
    pub zones: Vec<PublicDeliveryZoneResponse>,
    /// Fees, tax included. Empty: the carrier is asked for the fee when the buyer gives an address.
    pub rates: Vec<PublicDeliveryRateResponse>,
}

/// A zone, and where it is.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicDeliveryZoneResponse {
    pub id: Uuid,
    pub name: String,
    pub areas: Vec<PublicDeliveryAreaResponse>,
}

/// A province, or one commune of it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicDeliveryAreaResponse {
    pub province_code: String,
    /// `null`: no longer in force.
    pub province_name: Option<String>,
    /// `null`: the whole province.
    pub commune_code: Option<String>,
    pub commune_name: Option<String>,
}

/// A line of the fees.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicDeliveryRateResponse {
    /// One of `zones`; `null`: everywhere no other line names.
    pub zone_id: Option<Uuid>,
    /// Its name.
    pub zone: Option<String>,
    pub from_goods_minor: i64,
    pub up_to_grams: Option<i64>,
    pub fee_minor: i64,
    pub base_grams: i64,
    pub step_grams: Option<i64>,
    pub step_fee_minor: i64,
    pub free_from_minor: Option<i64>,
    pub min_days: Option<i32>,
    pub max_days: Option<i32>,
}

/// Names an order and proves it is yours.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuestParcelsRequest {
    /// Number of the order.
    #[validate(length(max = 40))]
    #[schema(example = "DH261226-0042")]
    number: String,
    /// The `access_key` you got when you ordered, also in the mail about the order.
    #[validate(length(max = 200))]
    #[schema(write_only)]
    access_key: String,
}

/// How many updates were in the message.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CarrierMessageResponse {
    received: usize,
}

impl Front {
    /// Các cách giao website này đang có, với phí đang áp dụng.
    async fn offers(
        &self,
        tenant: &TenantContext,
        org: Uuid,
    ) -> Result<Vec<(i32, PublicDeliveryServiceResponse)>, Error> {
        use autoxide_kernel::db::Queries as _;
        let read = tenant.db().read_latest();
        let services = offered(&read, tenant, org).await?;
        let ids: Vec<Uuid> = services.iter().map(|service| service.id).collect();
        let currency = self.service.catalog.currency(tenant).await?;
        let tariffs = in_force(&read, &ids, currency, Timestamp::now()).await?;
        let ids: Vec<Uuid> = tariffs.values().map(|tariff| tariff.id).collect();
        let mut rates = rates_of(&read, &ids).await?;
        let zones = rates.values().flatten().filter_map(|rate| rate.zone_id);
        let zones: Vec<Uuid> = zones.collect();
        let found = read.find::<Zone>().filter(Zone::ID.is_in(zones)).all().await?;
        let areas: HashMap<Uuid, Vec<Area>> =
            found.iter().map(|zone| (zone.id, areas_of(zone))).collect();
        let names: HashMap<Uuid, String> =
            found.into_iter().map(|zone| (zone.id, zone.name)).collect();
        let every: Vec<Area> = areas.values().flatten().cloned().collect();
        let places = &self.service.names_of(&every).await?;
        let shown = services.into_iter().filter_map(|service| {
            let tariff = tariffs.get(&service.id).filter(|_| !service.live_fee);
            let plug = service.carrier.as_deref().map(|name| self.service.carriers.get(name));
            // Bộ nối của hãng đã gỡ thì không ai chở; chưa có bảng phí thì người mua chưa chọn được. Cả hai đều chưa nói là có.
            if matches!(plug, Some(None)) || (tariff.is_none() && !service.live_fee) {
                return None;
            }
            let lines = tariff.and_then(|tariff| rates.remove(&tariff.id)).unwrap_or_default();
            let mut used: Vec<Uuid> = lines.iter().filter_map(|rate| rate.zone_id).collect();
            used.sort_unstable();
            used.dedup();
            let place = |area: &Area| {
                let province = area.province_code.clone();
                let commune = area.commune_code.clone();
                let name = |commune: String| places.get(&(province.clone(), commune)).cloned();
                PublicDeliveryAreaResponse {
                    province_name: name(String::new()),
                    commune_name: commune.clone().and_then(&name),
                    commune_code: commune,
                    province_code: province.clone(),
                }
            };
            let zones = used.iter().filter_map(|zone| {
                let areas = areas.get(zone)?.iter().map(place).collect();
                Some(PublicDeliveryZoneResponse {
                    id: *zone,
                    name: names.get(zone)?.clone(),
                    areas,
                })
            });
            let line = |rate: crate::entity::Rate| PublicDeliveryRateResponse {
                zone_id: rate.zone_id,
                zone: rate.zone_id.and_then(|zone| names.get(&zone).cloned()),
                from_goods_minor: rate.from_goods_minor,
                up_to_grams: rate.up_to_grams,
                fee_minor: rate.fee_minor,
                base_grams: rate.base_grams,
                step_grams: rate.step_grams,
                step_fee_minor: rate.step_fee_minor,
                free_from_minor: rate.free_from_minor,
                min_days: rate.min_days,
                max_days: rate.max_days,
            };
            let answer = PublicDeliveryServiceResponse {
                id: service.id,
                name: service.name,
                kind: service.kind,
                carrier: plug.flatten().map(|plug| plug.title().to_owned()),
                description: service.description,
                inspection: service.inspection,
                max_weight_grams: service.max_weight_grams,
                max_length_mm: service.max_length_mm,
                max_goods_minor: service.max_goods_minor,
                currency: currency.code().to_owned(),
                volume_divisor: tariff.and_then(|tariff| tariff.volume_divisor),
                zones: zones.collect(),
                rates: lines.into_iter().map(line).collect(),
            };
            Some((service.position, answer))
        });
        Ok(shown.collect())
    }

    async fn shown(
        &self,
        tenant: &TenantContext,
        proof: BuyerProof<'_>,
    ) -> Result<NoStore<Data<MyParcelsResponse>>, Error> {
        let (order, journeys) = self.service.journeys(tenant, proof).await?;
        let data = MyParcelsResponse {
            order_id: order.id,
            order_number: order.number,
            promised_from: order.promised.map(|(first, _)| first),
            promised_by: order.promised.map(|(_, last)| last),
            parcels: journeys.into_iter().map(Into::into).collect(),
        };
        Ok(NoStore(Data { data }))
    }
}

/// List how a website delivers.
///
/// No sign-in needed. For the page about delivery, which the law asks for: who delivers, where, within how many days, what it costs, and what the buyer
/// may check before paying. In the order of the shop. Empty for a shop that still uses the simple fees of `/orders/shipping-methods`. Answers carry `Cache-Control` for shared caches.
#[endpoint(
    get,
    path = "/public/services",
    public,
    params(SiteQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of ways to deliver.", body = Page<PublicDeliveryServiceResponse>),
        (status = 404, description = "There is no such website; code `shipping.site_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_public_services(
    State(front): State<Arc<Front>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<SiteQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<PublicCache<Page<PublicDeliveryServiceResponse>>, Error> {
    let page = PageRequest::try_from(page)?;
    let site = SiteChoice::of(query.site.as_deref(), &domain);
    let org = front.service.unit_of_site(&tenant, site).await?;
    let offers = front.offers(&tenant, org).await?;
    let key = |(position, one): &(i32, PublicDeliveryServiceResponse)| {
        format!("{position:010}:{}", one.id)
    };
    let page = page_of(offers, key, &page)?;
    Ok(PublicCache::new(page.map(|(_, one)| one), FRESH_SECONDS))
}

/// Follow the parcels of one of your orders.
///
/// Only the signed-in person themselves: an API key, app, AI agent or support staff is refused.
#[endpoint(
    get,
    path = "/me/orders/{order_id}",
    signed_in,
    params(("order_id" = Uuid, Path, description = "Id of your order.")),
    responses(
        (status = 200, description = "The parcels and where they were.", body = Data<MyParcelsResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `shipping.own_session_required`.", body = Problem),
        (status = 404, description = "You have no such order; code `shipping.order_not_found`.", body = Problem),
    )
)]
async fn list_my_parcels(
    State(front): State<Arc<Front>>,
    tenant: TenantContext,
    principal: Principal,
    Path(order_id): Path<Uuid>,
) -> Result<NoStore<Data<MyParcelsResponse>>, Error> {
    let user_id = account(&principal)?;
    front.shown(&tenant, BuyerProof::Account { user_id, order_id }).await
}

/// Follow the parcels of an order placed without an account.
///
/// No sign-in needed: the number of the order and its `access_key` open it. A wrong number and a wrong key get the same answer. Both are in the body so
/// that they stay out of access logs.
#[endpoint(
    post,
    path = "/guest/view",
    public,
    request_body = GuestParcelsRequest,
    responses(
        (status = 200, description = "The parcels and where they were.", body = Data<MyParcelsResponse>),
        (status = 404, description = "No order with this number and key; code `shipping.order_not_found`.", body = Problem),
        (status = 429, description = "Too many requests from this address; code `shipping.too_many_requests`.", body = Problem),
    )
)]
async fn view_guest_parcels(
    State(front): State<Arc<Front>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    ValidJson(input): ValidJson<GuestParcelsRequest>,
) -> Result<NoStore<Data<MyParcelsResponse>>, Error> {
    front.limits.check(&tenant, principal.as_ref(), &client).await?;
    let proof = BuyerProof::Key { number: &input.number, access_key: &input.access_key };
    front.shown(&tenant, proof).await
}

/// Receive updates from a carrier.
///
/// Only for carriers: paste the address of `GET /shipping/carriers` into their page. The body is whatever the carrier sends; its connector checks the
/// signature. The same message again changes nothing, and messages may come in any order. Answer other than 2xx: send it again later.
#[endpoint(
    post,
    path = "/webhooks/{carrier}/{token}",
    public,
    params(("carrier" = String, Path, description = "Name of the carrier."), ("token" = String, Path, description = "The last part of the address of the shop.")),
    request_body(content = String, content_type = "application/json", description = "As the carrier sends it."),
    responses(
        (status = 200, description = "Received.", body = Data<CarrierMessageResponse>),
        (status = 403, description = "The signature is wrong or the message cannot be read; code `shipping.webhook_refused`.", body = Problem),
        (status = 404, description = "There is no such address; code `shipping.webhook_unknown`.", body = Problem),
        (status = 503, description = "The shop is suspended, read-only or being moved (`shipping.webhook_later`); send it again later.", body = Problem),
    )
)]
async fn receive_carrier_message(
    State(front): State<Arc<Front>>,
    Path((carrier, token)): Path<(String, String)>,
    headers: Headers,
    body: Body,
) -> Result<Data<CarrierMessageResponse>, Error> {
    let received = front.service.carrier_message(&carrier, &token, &headers, &body.0).await?;
    Ok(Data { data: CarrierMessageResponse { received } })
}
