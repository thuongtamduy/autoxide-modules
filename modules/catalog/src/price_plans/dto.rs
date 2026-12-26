//! Kiểu vào / ra của endpoint giá nâng cao. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use autoxide_kernel::http::{Params, Schema, Validate};
use autoxide_kernel::time::{Date, Timestamp};
use modules_money::RoundingMode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::changes::{Changed, NewPrice, NewPrices};
use super::entity::{PriceHistory, PriceList, PricePlan};
use super::lists::{PlanState, PriceFilter, UnitPrices};
use crate::categories_http::version;
use crate::products_dto::{MeasurePriceResponse, measure_price};

/// Where a price plan stands now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PricePlanState {
    /// It has not started.
    Scheduled,
    /// It applies now (whether a buyer pays it depends on the other prices).
    Active,
    /// It expired, was stopped, or another lasting price replaced it.
    Ended,
    /// It was stopped before it started.
    Cancelled,
}

impl From<PlanState> for PricePlanState {
    fn from(state: PlanState) -> Self {
        match state {
            PlanState::Scheduled => PricePlanState::Scheduled,
            PlanState::Active => PricePlanState::Active,
            PlanState::Ended => PricePlanState::Ended,
            PlanState::Cancelled => PricePlanState::Cancelled,
        }
    }
}

impl From<PricePlanState> for PlanState {
    fn from(state: PricePlanState) -> Self {
        match state {
            PricePlanState::Scheduled => PlanState::Scheduled,
            PricePlanState::Active => PlanState::Active,
            PricePlanState::Ended => PlanState::Ended,
            PricePlanState::Cancelled => PlanState::Cancelled,
        }
    }
}

/// A price set apart from the list price: for a store, a price list, or a time.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PricePlanResponse {
    pub(super) id: Uuid,
    /// Unit of the organization tree where it applies, with the units below.
    org_id: Uuid,
    product_id: Uuid,
    variant_id: Uuid,
    /// The price list whose buyers get it; `null`: everyone.
    price_list_id: Option<Uuid>,
    /// ISO 4217 code.
    #[schema(example = "VND")]
    currency: String,
    /// In the smallest unit of the currency.
    #[schema(example = 590000)]
    amount_minor: i64,
    tax_included: bool,
    /// `true`: planned with an end. It comes before a lasting price of the same unit.
    temporary: bool,
    starts_at: Timestamp,
    /// From this moment it no longer applies; `null`: no end.
    ends_at: Option<Timestamp>,
    /// `scheduled`, `active`, `ended` or `cancelled`.
    #[schema(value_type = PricePlanState)]
    state: PricePlanState,
    /// What buyers paid just before this temporary price started, shown crossed out when it is higher; `null` when unknown.
    before_minor: Option<i64>,
    /// The prices set by one request have the same one.
    batch_id: Uuid,
    created_at: Timestamp,
}

impl From<PricePlan> for PricePlanResponse {
    fn from(plan: PricePlan) -> Self {
        PricePlanResponse {
            state: PlanState::of(&plan, Timestamp::now()).into(),
            id: plan.id,
            org_id: plan.org_id,
            product_id: plan.product_id,
            variant_id: plan.variant_id,
            price_list_id: plan.price_list_id,
            currency: plan.currency,
            amount_minor: plan.amount_minor,
            tax_included: plan.tax_included,
            temporary: plan.temporary,
            starts_at: plan.starts_at,
            ends_at: plan.ends_at,
            before_minor: plan.before_minor,
            batch_id: plan.batch_id,
            created_at: plan.created_at,
        }
    }
}

/// The result for one variant.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PriceChangeResponse {
    product_id: Uuid,
    variant_id: Uuid,
    /// Unit of the organization tree where the price applies.
    org_id: Uuid,
    /// The lasting price it replaces or goes before; `null`: there was none.
    before_minor: Option<i64>,
    amount_minor: i64,
    /// The price plan it made; `null`: the list price changed at once.
    plan: Option<PricePlanResponse>,
}

impl From<Changed> for PriceChangeResponse {
    fn from(changed: Changed) -> Self {
        PriceChangeResponse {
            product_id: changed.product_id,
            variant_id: changed.variant_id,
            org_id: changed.org_id,
            before_minor: changed.before_minor,
            amount_minor: changed.amount_minor,
            plan: changed.plan.map(PricePlanResponse::from),
        }
    }
}

/// The prices set by one request.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PriceChangesResponse {
    /// One per item, in the order you sent.
    pub(super) changes: Vec<PriceChangeResponse>,
}

/// The price of one variant to set.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PriceItemRequest {
    variant_id: Uuid,
    /// The new price, 0 to 999999999999999 in the smallest unit of the currency. Send exactly one of this, `change_minor` and
    /// `change_percent`.
    #[schema(example = 590000)]
    amount_minor: Option<i64>,
    /// An amount to add to the lasting price that applies there now (negative: take off).
    #[schema(example = -10000)]
    change_minor: Option<i64>,
    /// A percentage to add to the lasting price that applies there now (negative: take off): text from `-100` to `1000`, at most two
    /// decimals. Rounded once, as `round_to_minor` and `round_mode` say.
    #[schema(example = "-10")]
    change_percent: Option<String>,
    /// The lasting price you read: when it is another one now, nothing changes (`catalog.price_moved`).
    expected_minor: Option<i64>,
}

/// How a price changed by a percentage is rounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PriceRounding {
    /// To the nearest step; halfway, up.
    Nearest,
    Down,
    Up,
}

impl From<PriceRounding> for RoundingMode {
    fn from(rounding: PriceRounding) -> Self {
        match rounding {
            PriceRounding::Nearest => RoundingMode::HalfUp,
            PriceRounding::Down => RoundingMode::Down,
            PriceRounding::Up => RoundingMode::Up,
        }
    }
}

/// Prices to set, for 1 to 500 variants at once: all of them or none.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PriceChangesRequest {
    /// Unit of the organization tree (a store) where the prices apply, with the units below. Omitted: the unit of each product.
    org_id: Option<Uuid>,
    /// Only for buyers of this price list. They pay it when it is lower than the price for everyone. Omitted: everyone.
    price_list_id: Option<Uuid>,
    /// ISO 4217 code. Omitted: the currency you sell in (`catalog.currency`).
    #[schema(example = "VND")]
    currency: Option<String>,
    /// Whether the amounts include tax. In VND only the price of a price list may leave it out: its buyers pay it while it is lower than the
    /// price for everyone once the tax of the day is added, so the product needs a `tax_category`. Omitted: as the lasting price that
    /// applies there now (`true` when there is none). With `change_minor` or `change_percent` it cannot differ from that price.
    tax_included: Option<bool>,
    /// With `change_percent`: the new prices are multiples of this, in the smallest unit of the currency (`1000`: whole thousands of
    /// dong). Omitted: 1.
    #[schema(example = 1000)]
    round_to_minor: Option<i64>,
    /// With `change_percent`: `nearest` (the default), `down` or `up`.
    #[schema(inline)]
    round_mode: Option<PriceRounding>,
    /// Later than now. Omitted: now.
    starts_at: Option<Timestamp>,
    /// Makes a temporary price: from this moment the lasting price applies again. Omitted: no end.
    ends_at: Option<Timestamp>,
    items: Vec<PriceItemRequest>,
}

impl From<PriceChangesRequest> for NewPrices {
    fn from(request: PriceChangesRequest) -> Self {
        let items = request.items.into_iter().map(|item| NewPrice {
            variant_id: item.variant_id,
            amount_minor: item.amount_minor,
            change_minor: item.change_minor,
            change_percent: item.change_percent,
            expected_minor: item.expected_minor,
        });
        NewPrices {
            org_id: request.org_id,
            price_list_id: request.price_list_id,
            currency: request.currency,
            tax_included: request.tax_included,
            starts_at: request.starts_at,
            ends_at: request.ends_at,
            round_to_minor: request.round_to_minor,
            round_mode: request.round_mode.map(RoundingMode::from),
            items: items.collect(),
        }
    }
}

/// The price plans to stop.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StopPricePlansRequest {
    /// 1 to 500 ids: all of them are stopped or none.
    pub(super) ids: Vec<Uuid>,
}

/// The price plans after they were stopped.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct StoppedPricePlansResponse {
    /// In the order you sent.
    pub(super) plans: Vec<PricePlanResponse>,
}

/// Filters of the list of price plans.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PricePlanQuery {
    /// Only prices set for exactly this unit.
    org_id: Option<Uuid>,
    product_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    price_list_id: Option<Uuid>,
    #[param(inline)]
    state: Option<PricePlanState>,
}

impl From<PricePlanQuery> for PriceFilter {
    fn from(query: PricePlanQuery) -> Self {
        PriceFilter {
            org_id: query.org_id,
            product_id: query.product_id,
            variant_id: query.variant_id,
            price_list_id: query.price_list_id,
            state: query.state.map(PlanState::from),
        }
    }
}

/// Filters of the price history.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PriceHistoryQuery {
    /// Only prices of exactly this unit.
    org_id: Option<Uuid>,
    product_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    price_list_id: Option<Uuid>,
}

impl From<PriceHistoryQuery> for PriceFilter {
    fn from(query: PriceHistoryQuery) -> Self {
        PriceFilter {
            org_id: query.org_id,
            product_id: query.product_id,
            variant_id: query.variant_id,
            price_list_id: query.price_list_id,
            state: None,
        }
    }
}

/// One line of the price history: from `effective_at`, the price of this kind at this unit is `amount_minor`. Lines are never
/// changed or deleted.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PriceHistoryResponse {
    id: Uuid,
    /// Unit of the organization tree of the price.
    org_id: Uuid,
    product_id: Uuid,
    variant_id: Uuid,
    /// ISO 4217 code.
    #[schema(example = "VND")]
    currency: String,
    /// The price list; `null`: everyone.
    price_list_id: Option<Uuid>,
    /// `list` (the list price), `standing` (a lasting price of a store or a price list) or `temporary`.
    #[schema(example = "list")]
    kind: String,
    /// `null`: from then on there is no price of this kind here.
    amount_minor: Option<i64>,
    tax_included: bool,
    effective_at: Timestamp,
    /// The price plan that made the change; `null`: the list price was set directly.
    plan_id: Option<Uuid>,
    /// The request that set several prices at once.
    batch_id: Option<Uuid>,
    /// When the line was written; later than `effective_at` when a planned price was booked late.
    recorded_at: Timestamp,
}

impl From<PriceHistory> for PriceHistoryResponse {
    fn from(line: PriceHistory) -> Self {
        PriceHistoryResponse {
            id: line.id,
            org_id: line.org_id,
            product_id: line.product_id,
            variant_id: line.variant_id,
            currency: line.currency,
            price_list_id: line.price_list_id,
            kind: line.kind,
            amount_minor: line.amount_minor,
            tax_included: line.tax_included,
            effective_at: line.effective_at,
            plan_id: line.plan_id,
            batch_id: line.batch_id,
            recorded_at: line.recorded_at,
        }
    }
}

/// Which prices to work out.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct UnitPriceQuery {
    pub(super) product_id: Uuid,
    /// The unit that sells.
    pub(super) org_id: Uuid,
    /// A price list the buyer may use.
    pub(super) price_list_id: Option<Uuid>,
    /// ISO 4217 code. Omitted: the currency you sell in (`catalog.currency`).
    pub(super) currency: Option<String>,
}

/// What a buyer pays for one variant at the unit now, and where the price comes from.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UnitPriceResponse {
    variant_id: Uuid,
    sku: String,
    amount_minor: i64,
    /// The higher price to show crossed out: one really charged. `null` when there is none.
    compare_at_minor: Option<i64>,
    tax_included: bool,
    /// `amount_minor` with the tax of `tax_on`: the same number when it includes tax. `null`: the tax of the product is not known.
    with_tax_minor: Option<i64>,
    /// The price per kilogram, litre… when the net content of the variant is known; else `null`.
    measure_price: Option<MeasurePriceResponse>,
    /// The unit whose price it is: the one asked for or one above it.
    org_id: Uuid,
    /// The price plan it comes from; `null`: the list price.
    plan_id: Option<Uuid>,
    /// The price list it comes from; `null`: the price for everyone.
    price_list_id: Option<Uuid>,
    /// `true`: a temporary price, until `ends_at`.
    temporary: bool,
    ends_at: Option<Timestamp>,
}

/// The prices of a product at a unit.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UnitPricesResponse {
    /// ISO 4217 code.
    #[schema(example = "VND")]
    currency: String,
    /// Tax category of the product.
    #[schema(example = "vat.standard_reducible")]
    tax_category: Option<String>,
    /// Its rate on the day `tax_on`: a percentage, `not_subject` or `not_declared`. `null`: not known.
    #[schema(example = "8%")]
    tax_rate: Option<String>,
    /// The calendar day (Vietnam) whose tax is used here: today. A sale bears the tax of the day it arises (delivery; for a service, the
    /// payment when it comes first), which can be another day with another rate.
    tax_on: Date,
    /// The variants that have a price there, ordered by id.
    variants: Vec<UnitPriceResponse>,
}

impl UnitPricesResponse {
    pub(super) fn of(found: UnitPrices) -> Self {
        let currency = found.currency;
        let variants = found.variants.into_iter().map(|one| {
            let offer = one.charged.offer;
            UnitPriceResponse {
                with_tax_minor: offer.with_tax_minor,
                measure_price: measure_price(&one.variant, currency, offer.amount_minor),
                variant_id: one.variant.id,
                sku: one.variant.sku,
                amount_minor: offer.amount_minor,
                compare_at_minor: one.charged.compare_at_minor,
                tax_included: offer.tax_included,
                org_id: offer.org_id,
                plan_id: offer.plan_id,
                price_list_id: offer.price_list_id,
                temporary: offer.temporary,
                ends_at: offer.until,
            }
        });
        UnitPricesResponse {
            variants: variants.collect(),
            currency: currency.code().to_owned(),
            tax_category: found.tax_category,
            tax_rate: found.tax.map(|tax| tax.treatment.to_string()),
            tax_on: found.tax_on,
        }
    }
}

/// A price list: prices for a group of buyers.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PriceListResponse {
    id: Uuid,
    /// Unit of the organization tree that may use it, with the units below.
    org_id: Uuid,
    #[schema(example = "Wholesale")]
    name: String,
    /// `false`: nobody gets its prices.
    active: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the price list: the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<PriceList> for PriceListResponse {
    fn from(list: PriceList) -> Self {
        PriceListResponse {
            version: version(list.updated_at),
            id: list.id,
            org_id: list.org_id,
            name: list.name,
            active: list.active,
            created_at: list.created_at,
            updated_at: list.updated_at,
        }
    }
}

/// A new price list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreatePriceListRequest {
    /// 1 to 200 characters.
    #[schema(example = "Wholesale")]
    pub(super) name: String,
    /// Unit of the organization tree. Left out: the only unit where you may set prices; `org_required` when you work in
    /// several.
    pub(super) org_id: Option<Uuid>,
}

/// Changes to a price list; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePriceListRequest {
    pub(super) name: Option<String>,
    /// `false`: its buyers pay the price for everyone, from now on.
    pub(super) active: Option<bool>,
}
