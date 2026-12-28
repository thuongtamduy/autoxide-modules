//! Quy tắc của chương trình khách hàng thường xuyên: nhân viên soạn, và phần công khai cho website.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, NoStore, Path, PublicCache, Query, Routes, Schema, State, ValidJson, Validate,
    endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::law::today;
use crate::loyalty::entity::Tier;
use crate::loyalty::program::{Rules, TierInput, VersionInput};
use crate::loyalty::report::{MONTHS, Report, percent_text};
use crate::permissions::{CUSTOMERS_READ, LOYALTY_MANAGE};
use crate::service::CustomerService;

/// CDN giữ câu trả lời tối đa chừng này: quy tắc chỉ đổi theo ngày.
const FRESH_SECONDS: u32 = 300;

pub(crate) fn routes(service: Arc<CustomerService>) -> Routes {
    routes![
        get_public_loyalty,
        list_loyalty_versions,
        create_loyalty_version,
        get_loyalty_version,
        update_loyalty_version,
        delete_loyalty_version,
        get_loyalty_report
    ]
    .with_state(service)
}

/// A tier. List the lowest first.
#[derive(Debug, Clone, Serialize, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoyaltyTierRequest {
    /// `tier_id` of a tier of earlier rules that this one continues: its members keep it. Omitted: a new tier.
    pub(crate) tier_id: Option<Uuid>,
    /// 1 to 100 characters.
    #[schema(example = "Gold")]
    pub(crate) name: String,
    pub(crate) name_en: Option<String>,
    /// What a member needs within `tier_months`: money in the smallest unit of `currency`, or points, as `tier_basis` says. Higher than that of the tier
    /// before; 0 for the first: everybody has it.
    #[schema(example = 10_000_000)]
    pub(crate) threshold: i64,
    /// How fast members earn, in percent of the normal rate: 100 (default) to 1000.
    #[schema(example = 150)]
    pub(crate) earn_percent: Option<i32>,
    /// A price list of `catalog` its members buy from, unless their customer group has one.
    pub(crate) price_list_id: Option<Uuid>,
    /// What it gives, in words for buyers, at most 2000 characters.
    pub(crate) benefits: Option<String>,
    pub(crate) benefits_en: Option<String>,
}

/// The rules of the loyalty programme from a day on, all of them. Trade law asks to make public who runs it, where, from when to when, and its conditions: fill them in
/// for buyers to read.
#[derive(Debug, Clone, Serialize, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoyaltyVersionRequest {
    /// First day they hold, in Vietnam: after today. The very first rules may start today.
    pub(crate) starts_on: Date,
    /// Last day orders earn points and people can join; trade law asks to announce it. Points stay usable after it. To go on, write
    /// the next rules before this day.
    pub(crate) ends_on: Date,
    /// Name of the programme, 1 to 200 characters.
    #[schema(example = "Ada Club")]
    pub(crate) name: String,
    pub(crate) name_en: Option<String>,
    /// Terms for buyers, at most 20000 characters: how to take part, how points are earned, used and lost.
    pub(crate) terms: String,
    pub(crate) terms_en: Option<String>,
    /// Who runs it, as the law asks.
    pub(crate) seller_name: String,
    pub(crate) seller_address: String,
    pub(crate) seller_phone: String,
    /// Where it holds.
    #[schema(example = "All shops and the website, in Vietnam")]
    pub(crate) area: String,
    /// Currency of every amount here. Orders in another currency neither earn nor use points. Default `VND`.
    #[schema(example = "VND")]
    pub(crate) currency: Option<String>,
    /// Points for every `earn_per_minor` of goods paid; 0: orders earn nothing.
    #[schema(example = 1)]
    pub(crate) earn_points: i64,
    #[schema(example = 10_000)]
    pub(crate) earn_per_minor: i64,
    /// What one point takes off an order. Points already earned keep the value they had when they were earned.
    #[schema(example = 100)]
    pub(crate) point_value_minor: i64,
    /// Fewest points of one order. Default 1.
    pub(crate) min_redeem_points: Option<i64>,
    /// Most of the goods of an order that points can pay, in percent; 0: points cannot be used. Default 50. On each item the law allows points and other
    /// promotions together at most 50% of its price.
    #[schema(minimum = 0, maximum = 100)]
    pub(crate) max_redeem_percent: Option<i32>,
    /// Points expire at the end of the month so many months after they were earned, 1 to 120; omitted: never.
    #[schema(example = 12)]
    pub(crate) expiry_months: Option<i32>,
    /// What tiers look at: `spend` (default) or `points` earned.
    pub(crate) tier_basis: Option<String>,
    /// Over how many months, 1 to 120. Default 12.
    pub(crate) tier_months: Option<i32>,
    /// A tier is kept at least until the end of the month so many months later. Default 12.
    pub(crate) tier_keep_months: Option<i32>,
    /// Needed only when these rules take away something the rules before them promised: they end sooner, points are harder to earn or use, a tier is gone. The law
    /// protects who joined already, so say why it allows this (an event nobody could prevent, an order of an authority), at most 1000 characters. Staff see it; buyers do not.
    pub(crate) worse_reason: Option<String>,
    /// At most 10.
    #[schema(inline)]
    pub(crate) tiers: Option<Vec<LoyaltyTierRequest>>,
}

impl From<LoyaltyTierRequest> for TierInput {
    fn from(tier: LoyaltyTierRequest) -> Self {
        TierInput {
            id: tier.tier_id,
            name: tier.name,
            name_en: tier.name_en,
            threshold: tier.threshold,
            earn_percent: tier.earn_percent,
            price_list_id: tier.price_list_id,
            benefits: tier.benefits,
            benefits_en: tier.benefits_en,
        }
    }
}

impl From<LoyaltyVersionRequest> for VersionInput {
    fn from(input: LoyaltyVersionRequest) -> Self {
        VersionInput {
            starts_on: input.starts_on,
            ends_on: input.ends_on,
            name: input.name,
            name_en: input.name_en,
            terms: input.terms,
            terms_en: input.terms_en,
            seller_name: input.seller_name,
            seller_address: input.seller_address,
            seller_phone: input.seller_phone,
            area: input.area,
            currency: input.currency.unwrap_or_else(|| "VND".to_owned()),
            earn_points: input.earn_points,
            earn_per_minor: input.earn_per_minor,
            point_value_minor: input.point_value_minor,
            min_redeem_points: input.min_redeem_points.unwrap_or(1),
            max_redeem_percent: input.max_redeem_percent.unwrap_or(50),
            expiry_months: input.expiry_months,
            tier_basis: input.tier_basis.unwrap_or_else(|| "spend".to_owned()),
            tier_months: input.tier_months.unwrap_or(12),
            tier_keep_months: input.tier_keep_months.unwrap_or(12),
            worse_reason: input.worse_reason,
            tiers: input.tiers.unwrap_or_default().into_iter().map(TierInput::from).collect(),
        }
    }
}

/// A tier of the programme.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LoyaltyTierResponse {
    /// The same in later rules that continue it.
    tier_id: Uuid,
    /// 1 is the lowest.
    rank: i32,
    #[schema(example = "Gold")]
    name: String,
    name_en: Option<String>,
    threshold: i64,
    earn_percent: i32,
    price_list_id: Option<Uuid>,
    benefits: Option<String>,
    benefits_en: Option<String>,
}

impl From<&Tier> for LoyaltyTierResponse {
    fn from(tier: &Tier) -> Self {
        LoyaltyTierResponse {
            tier_id: tier.tier_id,
            rank: tier.rank,
            name: tier.name.clone(),
            name_en: tier.name_en.clone(),
            threshold: tier.threshold,
            earn_percent: tier.earn_percent,
            price_list_id: tier.price_list_id,
            benefits: tier.benefits.clone(),
            benefits_en: tier.benefits_en.clone(),
        }
    }
}

/// Rules of the loyalty programme.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LoyaltyVersionResponse {
    id: Uuid,
    starts_on: Date,
    ends_on: Date,
    /// They hold or held already, so they cannot be changed any more.
    started: bool,
    name: String,
    name_en: Option<String>,
    terms: String,
    terms_en: Option<String>,
    seller_name: String,
    seller_address: String,
    seller_phone: String,
    area: String,
    currency: String,
    earn_points: i64,
    earn_per_minor: i64,
    point_value_minor: i64,
    min_redeem_points: i64,
    max_redeem_percent: i32,
    expiry_months: Option<i32>,
    /// `spend` or `points`.
    tier_basis: String,
    tier_months: i32,
    tier_keep_months: i32,
    /// Why the law allowed these rules to take away something promised before; `null`: they take nothing away.
    worse_reason: Option<String>,
    tiers: Vec<LoyaltyTierResponse>,
    created_by: Option<Uuid>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of this record: the `ETag` of the REST responses, and the `version` MCP tools take.
    version: String,
}

impl From<Rules> for LoyaltyVersionResponse {
    fn from(rules: Rules) -> Self {
        let Rules { version: row, tiers } = rules;
        LoyaltyVersionResponse {
            id: row.id,
            starts_on: row.starts_on,
            ends_on: row.ends_on,
            started: row.starts_on <= today(),
            name: row.name,
            name_en: row.name_en,
            terms: row.terms,
            terms_en: row.terms_en,
            seller_name: row.seller_name,
            seller_address: row.seller_address,
            seller_phone: row.seller_phone,
            area: row.area,
            currency: row.currency,
            earn_points: row.earn_points,
            earn_per_minor: row.earn_per_minor,
            point_value_minor: row.point_value_minor,
            min_redeem_points: row.min_redeem_points,
            max_redeem_percent: row.max_redeem_percent,
            expiry_months: row.expiry_months,
            tier_basis: row.tier_basis,
            tier_months: row.tier_months,
            tier_keep_months: row.tier_keep_months,
            worse_reason: row.worse_reason,
            tiers: tiers.iter().map(LoyaltyTierResponse::from).collect(),
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
            version: version_string(row.updated_at),
        }
    }
}

fn tagged(rules: Rules) -> Tagged<LoyaltyVersionResponse> {
    let version = rules.version.updated_at;
    Tagged { version, data: rules.into() }
}

/// The loyalty programme as buyers may read it. Show all of it: the law asks for who runs it, where, from when to when, and the conditions.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicLoyaltyResponse {
    /// First day of these rules.
    starts_on: Date,
    ends_on: Date,
    name: String,
    name_en: Option<String>,
    terms: String,
    terms_en: Option<String>,
    seller_name: String,
    seller_address: String,
    seller_phone: String,
    area: String,
    currency: String,
    earn_points: i64,
    earn_per_minor: i64,
    point_value_minor: i64,
    min_redeem_points: i64,
    max_redeem_percent: i32,
    expiry_months: Option<i32>,
    tier_basis: String,
    tier_months: i32,
    tier_keep_months: i32,
    tiers: Vec<PublicLoyaltyTierResponse>,
    /// Who joins must be this old. Ask for the birth date first (`birth_date`); it is not kept.
    min_age: i32,
    /// Who joins must give the number of an identity paper (`identity_number`).
    identity_number_required: bool,
}

/// A tier as buyers may read it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicLoyaltyTierResponse {
    tier_id: Uuid,
    name: String,
    name_en: Option<String>,
    threshold: i64,
    earn_percent: i32,
    benefits: Option<String>,
    benefits_en: Option<String>,
}

impl PublicLoyaltyResponse {
    fn new(rules: Rules, (identity_number_required, min_age): (bool, i32)) -> Self {
        let Rules { version: row, tiers } = rules;
        PublicLoyaltyResponse {
            starts_on: row.starts_on,
            ends_on: row.ends_on,
            name: row.name,
            name_en: row.name_en,
            terms: row.terms,
            terms_en: row.terms_en,
            seller_name: row.seller_name,
            seller_address: row.seller_address,
            seller_phone: row.seller_phone,
            area: row.area,
            currency: row.currency,
            earn_points: row.earn_points,
            earn_per_minor: row.earn_per_minor,
            point_value_minor: row.point_value_minor,
            min_redeem_points: row.min_redeem_points,
            max_redeem_percent: row.max_redeem_percent,
            expiry_months: row.expiry_months,
            tier_basis: row.tier_basis,
            tier_months: row.tier_months,
            tier_keep_months: row.tier_keep_months,
            tiers: tiers
                .into_iter()
                .map(|tier| PublicLoyaltyTierResponse {
                    tier_id: tier.tier_id,
                    name: tier.name,
                    name_en: tier.name_en,
                    threshold: tier.threshold,
                    earn_percent: tier.earn_percent,
                    benefits: tier.benefits,
                    benefits_en: tier.benefits_en,
                })
                .collect(),
            min_age,
            identity_number_required,
        }
    }
}

/// Members of a tier.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LoyaltyTierCountResponse {
    /// `null`: no tier yet.
    tier_id: Option<Uuid>,
    name: Option<String>,
    members: i64,
}

/// The programme in numbers.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LoyaltyReportResponse {
    members: i64,
    tiers: Vec<LoyaltyTierCountResponse>,
    /// Points members can still use, and what they would take off orders.
    points: i64,
    worth_minor: i64,
    currency: String,
    /// The last so many months; the amounts below are of the orders completed in them.
    months: i32,
    /// Goods paid that earned points or counted for tiers.
    counted_minor: i64,
    /// What points took off those orders.
    redeemed_minor: i64,
    /// `redeemed_minor` in percent of the goods before points, and the most the law allows for a whole programme.
    #[schema(example = "1.25")]
    redeemed_percent: String,
    #[schema(example = "50.00")]
    allowed_percent: String,
}

impl From<Report> for LoyaltyReportResponse {
    fn from(report: Report) -> Self {
        let rules = &report.rules;
        let tiers = report.tiers.iter().map(|(id, members)| LoyaltyTierCountResponse {
            tier_id: *id,
            name: rules.tier(*id).map(|tier| tier.name.clone()),
            members: *members,
        });
        LoyaltyReportResponse {
            members: report.members,
            tiers: tiers.collect(),
            points: report.points,
            worth_minor: report.worth_minor,
            currency: rules.version.currency.clone(),
            months: MONTHS,
            counted_minor: report.counted_minor,
            redeemed_minor: report.redeemed_minor,
            redeemed_percent: percent_text(report.share),
            allowed_percent: percent_text(report.allowed),
        }
    }
}

/// Get the loyalty programme for the website.
///
/// No sign-in needed: the rules in force today. Answers carry `Cache-Control` for shared caches.
#[endpoint(
    get,
    path = "/public/loyalty",
    public,
    responses(
        (status = 200, description = "The programme.", body = Data<PublicLoyaltyResponse>),
        (status = 404, description = "This shop has no programme now; code `customers.no_public_loyalty`.", body = Problem),
    )
)]
async fn get_public_loyalty(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
) -> Result<PublicCache<Data<PublicLoyaltyResponse>>, Error> {
    let rules = service.public_rules(&tenant).await?;
    let needs = service.joining_needs(&tenant).await?;
    let data = PublicLoyaltyResponse::new(rules, needs);
    Ok(PublicCache::new(Data { data }, FRESH_SECONDS))
}

/// List the rules of the loyalty programme.
///
/// Requires `customers.read` at some unit: what the rules say is public anyway. Past, present and planned ones, last written first. Those in force are the ones with the
/// latest `starts_on` that is not after today.
#[endpoint(
    get,
    path = "/loyalty/versions",
    permission = "customers.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of rules.", body = Page<LoyaltyVersionResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_loyalty_versions(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<LoyaltyVersionResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let page = PageRequest::try_from(query)?;
    Ok(service.list_versions(&tenant, &page).await?.map(LoyaltyVersionResponse::from))
}

/// Write rules of the loyalty programme for a day to come.
///
/// Requires `customers.loyalty.manage` at the root unit: the programme is one for all units. From their first day on the rules replace the ones before and cannot be changed:
/// members rely on them. Points already earned keep their value and their last day; orders already placed keep the rules of their day. Refused when points would give
/// back more than the law allows, and when the rules take away something the rules before promised (`worse` in `errors`) without a `worse_reason`. Retry safely with an `Idempotency-Key` header. An AI agent's call waits for a person's approval.
#[endpoint(
    post,
    path = "/loyalty/versions",
    permission = "customers.loyalty.manage", approval = "agent",
    request_body = LoyaltyVersionRequest,
    responses(
        (status = 201, description = "Written.", body = Data<LoyaltyVersionResponse>),
        (status = 403, description = "Missing permission `customers.loyalty.manage` (`permission_denied`), or not at the root unit (`org_out_of_scope`).", body = Problem),
        (status = 409, description = "Other rules start on that day (`customers.loyalty_day_taken`), too many wait for theirs (`customers.too_many_loyalty_versions`), or the rules after these would then take away something promised (`customers.loyalty_next_rules_worse`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_loyalty_version(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<LoyaltyVersionRequest>,
) -> Result<Created<LoyaltyVersionResponse>, Error> {
    principal.may_attempt(&LOYALTY_MANAGE)?;
    let rules = service.create_version(&tenant, &principal, input.into()).await?;
    let place = format!("/customers/loyalty/versions/{}", rules.version.id);
    Ok(Created::new(place, rules.into()))
}

/// Get rules of the loyalty programme.
///
/// Requires `customers.read` at some unit.
#[endpoint(
    get,
    path = "/loyalty/versions/{version_id}",
    permission = "customers.read",
    params(("version_id" = Uuid, Path, description = "Id of the rules.")),
    responses(
        (status = 200, description = "The rules.", body = Data<LoyaltyVersionResponse>, etag),
        (status = 404, description = "Nothing with this id; code `customers.loyalty_version_not_found`.", body = Problem),
    )
)]
async fn get_loyalty_version(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<LoyaltyVersionResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    Ok(tagged(service.get_version(&tenant, id).await?))
}

/// Change rules that did not start yet.
///
/// Requires `customers.loyalty.manage` at the root unit and the `If-Match` header. Send all of them: they replace what is there. An AI agent's call waits for a person's
/// approval.
#[endpoint(
    put,
    path = "/loyalty/versions/{version_id}",
    permission = "customers.loyalty.manage", approval = "agent",
    params(("version_id" = Uuid, Path, description = "Id of the rules."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = LoyaltyVersionRequest,
    responses(
        (status = 200, description = "The rules after the change.", body = Data<LoyaltyVersionResponse>, etag),
        (status = 404, description = "Nothing with this id; code `customers.loyalty_version_not_found`.", body = Problem),
        (status = 409, description = "They already hold (`customers.loyalty_version_started`), others start on that day (`customers.loyalty_day_taken`), or the rules after these would then take away something promised (`customers.loyalty_next_rules_worse`).", body = Problem),
        (status = 412, description = "They changed since you read them; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_loyalty_version(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<LoyaltyVersionRequest>,
) -> Result<Tagged<LoyaltyVersionResponse>, Error> {
    principal.may_attempt(&LOYALTY_MANAGE)?;
    let expected = if_match.required()?;
    let rules = service.update_version(&tenant, &principal, id, input.into(), expected).await?;
    Ok(tagged(rules))
}

/// Delete rules that did not start yet.
///
/// Requires `customers.loyalty.manage` at the root unit and the `If-Match` header. The rules before them go on. An AI agent's call waits for a person's approval.
#[endpoint(
    delete,
    path = "/loyalty/versions/{version_id}",
    permission = "customers.loyalty.manage", approval = "agent",
    params(("version_id" = Uuid, Path, description = "Id of the rules."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "Nothing with this id; code `customers.loyalty_version_not_found`.", body = Problem),
        (status = 409, description = "They already hold (`customers.loyalty_version_started`), or the rules after them would then take away something promised (`customers.loyalty_next_rules_worse`).", body = Problem),
        (status = 412, description = "They changed since you read them; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_loyalty_version(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&LOYALTY_MANAGE)?;
    let expected = if_match.required()?;
    service.delete_version(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// Get the loyalty programme in numbers.
///
/// Requires `customers.loyalty.manage` at the root unit: members per tier, points not used yet, and how much of the goods points paid in the last 12 months, next to what the
/// law allows.
#[endpoint(
    get,
    path = "/loyalty/report",
    permission = "customers.loyalty.manage",
    responses(
        (status = 200, description = "The numbers.", body = Data<LoyaltyReportResponse>),
        (status = 409, description = "There is no programme now; code `customers.no_loyalty_program`.", body = Problem),
    )
)]
async fn get_loyalty_report(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoStore<Data<LoyaltyReportResponse>>, Error> {
    principal.may_attempt(&LOYALTY_MANAGE)?;
    let report = service.loyalty_report(&tenant, &principal).await?;
    Ok(NoStore(Data { data: report.into() }))
}
