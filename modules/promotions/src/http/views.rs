//! Hình dạng JSON của một chương trình, dùng ở nhiều endpoint và ở tool MCP.

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::{Date, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::entity::{Program, trigger};
use crate::programs::input::{BenefitInput, ProgramInput, TierText};
use crate::programs::legal::Finding;
use crate::programs::{Target, TierInput, from_json, phase};
use crate::text::percent_text;

/// Something a promotion is about.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetRequest {
    /// `product`, `variant`, `category` (with the categories below it) or `brand`.
    #[schema(example = "category")]
    kind: String,
    id: Uuid,
}

impl From<TargetRequest> for Target {
    fn from(input: TargetRequest) -> Self {
        Target { kind: input.kind, id: input.id }
    }
}

/// One step of a quantity price: from this many items on. Exactly one of `percent` and `price_minor`.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TierRequest {
    #[schema(minimum = 1, example = 10)]
    from_quantity: i64,
    /// Percent off, at most two digits after the point: `5`, `7.5`.
    #[schema(example = "5")]
    percent: Option<String>,
    /// Price of each item, tax included.
    price_minor: Option<i64>,
}

/// What a promotion gives. Send only the fields its `kind` uses.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BenefitRequest {
    /// - `percent`: `percent` off the goods it is about, on their total.
    /// - `amount`: `amount_minor` once per order, shared out over those goods.
    /// - `amount_each`: `amount_minor` off each item.
    /// - `buy_get`: for every `buy_quantity` items bought, `get_quantity` are reduced by `percent` (omitted: free). The cheapest ones; the reduction is
    ///   shared out over the whole set, so a return of a part gives back the right share.
    /// - `tiers`: a price by quantity, see `tiers` and `count_by`.
    /// - `shipping_percent`, `shipping_amount`: off the delivery fee.
    #[schema(example = "percent")]
    kind: String,
    /// At most two digits after the point: `10`, `7.5`.
    #[schema(example = "10")]
    percent: Option<String>,
    /// Tax included, in the smallest unit of the currency.
    amount_minor: Option<i64>,
    /// Never more than this for one order.
    max_discount_minor: Option<i64>,
    buy_quantity: Option<i64>,
    get_quantity: Option<i64>,
    /// `buy_get`: at most this many sets in one order.
    max_sets: Option<i64>,
    /// `tiers`: what is counted together: `variant` (default), `product` (all its variants) or `all` goods it is about.
    count_by: Option<String>,
    /// `tiers`: 1 to 20 steps, smallest quantity first.
    #[schema(inline)]
    tiers: Option<Vec<TierRequest>>,
}

impl From<BenefitRequest> for BenefitInput {
    fn from(input: BenefitRequest) -> Self {
        BenefitInput {
            kind: input.kind,
            percent: input.percent,
            amount_minor: input.amount_minor,
            cap_minor: input.max_discount_minor,
            buy_quantity: input.buy_quantity,
            get_quantity: input.get_quantity,
            max_sets: input.max_sets,
            count_by: input.count_by,
            tiers: input
                .tiers
                .unwrap_or_default()
                .into_iter()
                .map(|tier| TierText {
                    from_quantity: tier.from_quantity,
                    percent: tier.percent,
                    price_minor: tier.price_minor,
                })
                .collect(),
        }
    }
}

/// Everything about a promotion that the person who prepares it decides.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProgramRequest {
    /// For staff; at most 200 characters.
    #[schema(example = "Tet 2027, kitchen")]
    name: String,
    /// What buyers read, also in their order; at most 200 characters.
    #[schema(example = "Giảm 10% đồ bếp")]
    title: String,
    /// The title for buyers who read English.
    title_en: Option<String>,
    /// The published terms, plain text; at most 10000 characters.
    terms: Option<String>,
    terms_en: Option<String>,
    #[schema(inline)]
    benefit: BenefitRequest,
    /// The goods it is about; omitted or empty: all goods. Goods the law does not let anyone promote (alcohol, tobacco, medicine, breast-milk substitutes) never
    /// get a discount, listed here or not.
    #[schema(inline)]
    include: Option<Vec<TargetRequest>>,
    /// Never these, also when `include` covers them.
    #[schema(inline)]
    exclude: Option<Vec<TargetRequest>>,
    /// `buy_get`: what is reduced, when it is not the goods bought. The buyer puts it in the cart.
    #[schema(inline)]
    gifts: Option<Vec<TargetRequest>>,
    /// Only for customers of these groups, or of these tiers of the loyalty programme (`tiers[].tier_id` of `GET /customers/loyalty/versions`); omitted or empty: for everybody.
    group_ids: Option<Vec<Uuid>>,
    /// `true`: only for the first order of a buyer, who has to be signed in. Default `false`.
    first_order: Option<bool>,
    /// The goods it is about have to cost at least this much, before any promotion. Default 0.
    #[schema(minimum = 0, example = 500000)]
    min_amount_minor: Option<i64>,
    /// The order needs at least this many of them. Default 0.
    #[schema(minimum = 0)]
    min_quantity: Option<i64>,
    /// `true`: also on goods whose price comes from a price list of a customer group. Default `false`. The prices of a
    /// tier of the loyalty programme do not count as such: promotions always come on top of them.
    with_price_lists: Option<bool>,
    /// `automatic` (default), or `code`: only with a discount code.
    #[schema(example = "automatic")]
    trigger: Option<String>,
    /// `true`: websites show it, with the codes everybody may use. Default `false`.
    listed: Option<bool>,
    /// 0 to 10000: lower ones are taken off first. Default 100.
    #[schema(minimum = 0, maximum = 10000)]
    priority: Option<i32>,
    /// `true`: never together with another promotion on goods; the buyer gets whichever is worth more. Default `false`. Not for promotions
    /// on the delivery fee: an order gets one of those at most, next to whatever it gets on goods.
    exclusive: Option<bool>,
    /// Of the promotions on goods with the same group, an order gets one only: the choice that takes most off the order. Not for promotions
    /// on the delivery fee.
    #[schema(example = "season")]
    exclusion_group: Option<String>,
    /// It holds from this moment.
    starts_at: Timestamp,
    /// It no longer holds from this moment. The law does not let you stop it earlier without a reason.
    ends_at: Timestamp,
    /// Most orders that may have it.
    #[schema(minimum = 1)]
    max_uses: Option<i64>,
    /// Most orders of one buyer; buyers who are not signed in do not get it then.
    #[schema(minimum = 1)]
    max_uses_per_buyer: Option<i64>,
    /// Most it may take off in all.
    #[schema(minimum = 1)]
    budget_minor: Option<i64>,
}

impl From<ProgramRequest> for ProgramInput {
    fn from(input: ProgramRequest) -> Self {
        let targets = |list: Option<Vec<TargetRequest>>| {
            list.unwrap_or_default().into_iter().map(Into::into).collect()
        };
        ProgramInput {
            name: input.name,
            title: input.title,
            title_en: input.title_en,
            terms: input.terms,
            terms_en: input.terms_en,
            benefit: input.benefit.into(),
            include: targets(input.include),
            exclude: targets(input.exclude),
            gifts: targets(input.gifts),
            group_ids: input.group_ids.unwrap_or_default(),
            first_order: input.first_order.unwrap_or(false),
            min_amount_minor: input.min_amount_minor.unwrap_or(0),
            min_quantity: input.min_quantity.unwrap_or(0),
            with_price_lists: input.with_price_lists.unwrap_or(false),
            trigger: input.trigger.unwrap_or_else(|| trigger::AUTOMATIC.to_owned()),
            listed: input.listed.unwrap_or(false),
            priority: input.priority.unwrap_or(100),
            exclusive: input.exclusive.unwrap_or(false),
            exclusion_group: input.exclusion_group,
            starts_at: input.starts_at,
            ends_at: input.ends_at,
            max_uses: input.max_uses,
            max_uses_per_buyer: input.max_uses_per_buyer,
            budget_minor: input.budget_minor,
        }
    }
}

/// Something a promotion is about.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TargetResponse {
    /// `product`, `variant`, `category` or `brand`.
    kind: String,
    id: Uuid,
}

/// One step of a quantity price.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TierResponse {
    from_quantity: i64,
    percent: Option<String>,
    price_minor: Option<i64>,
}

/// What a promotion gives; see the fields of the request.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct BenefitResponse {
    /// `percent`, `amount`, `amount_each`, `buy_get`, `tiers`, `shipping_percent` or `shipping_amount`.
    #[schema(example = "percent")]
    kind: String,
    #[schema(example = "10")]
    percent: Option<String>,
    amount_minor: Option<i64>,
    max_discount_minor: Option<i64>,
    buy_quantity: Option<i64>,
    get_quantity: Option<i64>,
    max_sets: Option<i64>,
    count_by: Option<String>,
    #[schema(inline)]
    tiers: Vec<TierResponse>,
}

impl BenefitResponse {
    pub(crate) fn of(row: &Program) -> Result<Self, Error> {
        let tiers = from_json::<Vec<TierInput>>(&row.tiers)?.into_iter().map(|tier| TierResponse {
            from_quantity: tier.from,
            percent: tier.percent.map(percent_text),
            price_minor: tier.price_minor,
        });
        Ok(BenefitResponse {
            kind: row.kind.clone(),
            percent: row.percent.map(percent_text),
            amount_minor: row.amount_minor,
            max_discount_minor: row.cap_minor,
            buy_quantity: row.buy_quantity,
            get_quantity: row.get_quantity,
            max_sets: row.max_sets,
            count_by: row.count_by.clone(),
            tiers: tiers.collect(),
        })
    }
}

pub(crate) fn targets(raw: &str) -> Result<Vec<TargetResponse>, Error> {
    let targets = from_json::<Vec<Target>>(raw)?.into_iter();
    Ok(targets.map(|one| TargetResponse { kind: one.kind, id: one.id }).collect())
}

/// What the shop declared about the law.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProgramLegalResponse {
    /// Why it may give more than the usual legal limit; `none`: it may not.
    #[schema(example = "none")]
    exemption: String,
    /// The document for that.
    exemption_reference: Option<String>,
    /// When the authorities were notified.
    notified_on: Option<Date>,
    /// Number of that notice.
    notice_reference: Option<String>,
    /// Whether `gift_at_cost` is compared with what the gift cost in stock; `false`: it stands on the document alone.
    cost_compared: bool,
}

/// A promotion.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProgramResponse {
    id: Uuid,
    /// It holds for sales at this unit and the units below.
    org_id: Uuid,
    name: String,
    title: String,
    title_en: Option<String>,
    terms: Option<String>,
    terms_en: Option<String>,
    /// What people set: `draft`, `active`, `paused` or `ended`.
    status: String,
    /// What that means now: `draft`, `scheduled`, `running`, `paused` or `finished`.
    #[schema(example = "running")]
    phase: String,
    #[schema(inline)]
    benefit: BenefitResponse,
    #[schema(example = "VND")]
    currency: String,
    include: Vec<TargetResponse>,
    exclude: Vec<TargetResponse>,
    gifts: Vec<TargetResponse>,
    group_ids: Vec<Uuid>,
    first_order: bool,
    min_amount_minor: i64,
    min_quantity: i64,
    with_price_lists: bool,
    trigger: String,
    listed: bool,
    priority: i32,
    exclusive: bool,
    exclusion_group: Option<String>,
    starts_at: Timestamp,
    ends_at: Timestamp,
    max_uses: Option<i64>,
    max_uses_per_buyer: Option<i64>,
    budget_minor: Option<i64>,
    /// Orders that have it and were not cancelled.
    used_count: i64,
    /// What it took off them.
    used_minor: i64,
    #[schema(inline)]
    legal: ProgramLegalResponse,
    /// When it was turned on for the first time.
    activated_at: Option<Timestamp>,
    /// When it was ended by hand.
    closed_at: Option<Timestamp>,
    /// Why it was last stopped: a code.
    stop_reason: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the promotion: the `ETag` of the REST responses, without quotes. Orders that use it do not change it.
    version: String,
}

impl TryFrom<Program> for ProgramResponse {
    type Error = Error;

    fn try_from(row: Program) -> Result<Self, Error> {
        Ok(ProgramResponse {
            phase: phase(&row, Timestamp::now()).to_owned(),
            benefit: BenefitResponse::of(&row)?,
            include: targets(&row.include)?,
            exclude: targets(&row.exclude)?,
            gifts: targets(&row.gifts)?,
            group_ids: from_json(&row.group_ids)?,
            version: version_string(row.updated_at),
            legal: ProgramLegalResponse {
                exemption: row.exemption,
                exemption_reference: row.exemption_reference,
                notified_on: row.notified_on,
                notice_reference: row.notice_reference,
                cost_compared: row.cost_compared,
            },
            id: row.id,
            org_id: row.org_id,
            name: row.name,
            title: row.title,
            title_en: row.title_en,
            terms: row.terms,
            terms_en: row.terms_en,
            status: row.status,
            currency: row.currency,
            first_order: row.first_order,
            min_amount_minor: row.min_amount_minor,
            min_quantity: row.min_quantity,
            with_price_lists: row.with_price_lists,
            trigger: row.trigger,
            listed: row.listed,
            priority: row.priority,
            exclusive: row.exclusive,
            exclusion_group: row.exclusion_group,
            starts_at: row.starts_at,
            ends_at: row.ends_at,
            max_uses: row.max_uses,
            max_uses_per_buyer: row.max_uses_per_buyer,
            budget_minor: row.budget_minor,
            used_count: row.used_count,
            used_minor: row.used_minor,
            activated_at: row.activated_at,
            closed_at: row.closed_at,
            stop_reason: row.stop_reason,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }
}

/// The part of the law something rests on.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct BasisResponse {
    /// The document.
    #[schema(example = "Thông tư 39/2025/TT-BCT")]
    document: String,
    #[schema(example = "Điều 4 khoản 1")]
    article: String,
    /// Where to read it.
    url: String,
    /// What it says, in Vietnamese.
    text_vi: String,
    /// What it says, in English.
    text_en: String,
}

impl BasisResponse {
    pub(crate) fn of(basis: &crate::law::Basis) -> Result<Self, Error> {
        let sources = &crate::law::pack()?.sources;
        let source = sources.iter().find(|one| one.code == basis.source);
        let source = source.ok_or_else(|| Error::internal("a basis names an unknown source"))?;
        let name = |language: &str| basis.names.get(language).cloned().unwrap_or_default();
        Ok(BasisResponse {
            document: source.title.clone(),
            article: basis.article.clone(),
            url: source.url.clone(),
            text_vi: name("vi"),
            text_en: name("en"),
        })
    }
}

/// Something to look at before a promotion is turned on.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FindingResponse {
    /// `already_over`, `no_codes`, `above_legal_limit`, `outside_periods`, `exemption_without_reference`, `notice_missing`, `seller_missing`, `limit_not_announced`,
    /// `goods_not_promotable` or `cost_not_compared`.
    code: String,
    /// `true`: it cannot be turned on before this is put right.
    blocks: bool,
    /// In English; translate by `code`. `basis` has the words of the law in Vietnamese too.
    message: String,
    basis: Option<BasisResponse>,
}

impl TryFrom<Finding> for FindingResponse {
    type Error = Error;

    fn try_from(found: Finding) -> Result<Self, Error> {
        Ok(FindingResponse {
            code: found.problem.code,
            blocks: found.blocks,
            message: found.problem.message,
            basis: found.basis.map(BasisResponse::of).transpose()?,
        })
    }
}
