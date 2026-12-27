//! Nhân viên thử một giỏ hàng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoStore, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::offers::trial::{Trial, TrialInput};
use crate::permissions::PROMOTIONS_READ;
use crate::service::PromotionService;

pub(super) fn routes(service: Arc<PromotionService>) -> Routes {
    routes![evaluate_basket].with_state(service)
}

/// How many of a variant.
#[derive(Debug, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BasketLineRequest {
    variant_id: Uuid,
    #[schema(minimum = 1, example = 2)]
    quantity: i64,
}

/// A basket to try promotions on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvaluateBasketRequest {
    /// The unit that would sell.
    org_id: Uuid,
    /// 1 to 100 lines, each variant once. Prices come from the price list.
    #[schema(inline, min_items = 1, max_items = 100)]
    lines: Vec<BasketLineRequest>,
    /// Codes as a buyer would type them, at most 10. Wrong ones count as attempts of yours, as with buyers.
    codes: Option<Vec<String>>,
    /// Try it as this customer: their group, their price list, what they used before.
    customer_id: Option<Uuid>,
    /// Try it as the first order of the buyer (`true`) or a later one (`false`). Omitted: a buyer who is not signed in.
    first_order: Option<bool>,
    /// Delivery fee, tax included.
    #[schema(minimum = 0)]
    shipping_fee_minor: Option<i64>,
    /// Also try this promotion, whether it is turned on or not: a draft, for example.
    program_id: Option<Uuid>,
    /// Language of the explanations: `vi` (default) or another one, which gives English.
    #[validate(length(max = 35))]
    locale: Option<String>,
}

impl From<EvaluateBasketRequest> for TrialInput {
    fn from(input: EvaluateBasketRequest) -> Self {
        TrialInput {
            org_id: input.org_id,
            lines: input.lines.into_iter().map(|line| (line.variant_id, line.quantity)).collect(),
            codes: input.codes.unwrap_or_default(),
            customer_id: input.customer_id,
            first_order: input.first_order,
            shipping_fee_minor: input.shipping_fee_minor,
            program_id: input.program_id,
            locale: input.locale,
        }
    }
}

/// A line of the basket. Amounts are for the whole line, tax included.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EvaluatedLineResponse {
    variant_id: Uuid,
    quantity: i64,
    amount_minor: i64,
    /// What it cost just before the temporary price that holds now: the limit of the law counts from here.
    normal_minor: i64,
    discount_minor: i64,
    total_minor: i64,
}

/// What a promotion took off one line.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LineDiscountResponse {
    variant_id: Uuid,
    amount_minor: i64,
}

/// One promotion that was looked at.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EvaluationStepResponse {
    program_id: Uuid,
    title: String,
    /// `true`: it lowers the delivery fee.
    on_shipping: bool,
    applied: bool,
    /// Why it did not apply: `no_goods`, `below_minimum`, `buy_more`, `gift_missing`, `not_combined`, `nothing_left`, `used_up`, `sign_in`, `not_for_buyer`,
    /// `not_first_order` or `no_delivery_fee`.
    reason: Option<String>,
    /// What it was worked out on: what earlier promotions left.
    base_minor: i64,
    amount_minor: i64,
    lines: Vec<LineDiscountResponse>,
    /// What made it smaller: `program_cap`, `order_cap` or `legal_cap`.
    lowered_by: Vec<String>,
    /// How much of it is above the limit of the law, on a server set only to warn.
    above_legal_limit_minor: i64,
    /// As the buyer reads it.
    explanation: Option<String>,
}

/// A code that opened nothing.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UnopenedCodeResponse {
    /// As typed.
    code: String,
    /// `not_usable` or `too_many_attempts`.
    reason: String,
}

/// What a basket would cost.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EvaluationResponse {
    #[schema(example = "VND")]
    currency: String,
    lines: Vec<EvaluatedLineResponse>,
    /// Variants that cannot be tried: not on sale here now, or with a price without tax.
    left_out: Vec<Uuid>,
    /// First the promotions that apply, in the order they are taken off, then the others.
    steps: Vec<EvaluationStepResponse>,
    refused_codes: Vec<UnopenedCodeResponse>,
    goods_minor: i64,
    discount_minor: i64,
    shipping_minor: i64,
    shipping_discount_minor: i64,
    total_minor: i64,
}

impl From<Trial> for EvaluationResponse {
    fn from(trial: Trial) -> Self {
        let lines = trial.lines.into_iter().map(|line| EvaluatedLineResponse {
            variant_id: line.variant_id,
            quantity: line.quantity,
            amount_minor: line.amount,
            normal_minor: line.normal,
            discount_minor: line.discount,
            total_minor: line.total,
        });
        let steps = trial.steps.into_iter().map(|step| EvaluationStepResponse {
            program_id: step.program_id,
            title: step.title,
            on_shipping: step.on_shipping,
            applied: step.reason.is_none(),
            reason: step.reason.map(str::to_owned),
            base_minor: step.base,
            amount_minor: step.amount,
            lines: step
                .lines
                .into_iter()
                .map(|(variant_id, amount_minor)| LineDiscountResponse { variant_id, amount_minor })
                .collect(),
            lowered_by: step.lowered.into_iter().map(str::to_owned).collect(),
            above_legal_limit_minor: step.over,
            explanation: step.explanation,
        });
        let refused = trial.refused_codes.into_iter();
        let refused =
            refused.map(|(code, reason)| UnopenedCodeResponse { code, reason: reason.to_owned() });
        EvaluationResponse {
            currency: trial.currency.code().to_owned(),
            lines: lines.collect(),
            left_out: trial.left_out,
            steps: steps.collect(),
            refused_codes: refused.collect(),
            goods_minor: trial.goods,
            discount_minor: trial.discount,
            shipping_minor: trial.shipping,
            shipping_discount_minor: trial.shipping_discount,
            total_minor: trial.total,
        }
    }
}

/// Try promotions on a basket.
///
/// Requires `promotions.read` at the unit that would sell. Shows every step: which promotion applied, on what, how much, what lowered it, and why the others did not. The same
/// calculation as for an order; nothing is saved and no use is taken.
#[endpoint(
    post,
    path = "/evaluate",
    permission = "promotions.read",
    request_body = EvaluateBasketRequest,
    responses(
        (status = 200, description = "What the basket would cost, and why.", body = Data<EvaluationResponse>),
        (status = 404, description = "`program_id` is not a promotion you may see; code `promotions.program_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn evaluate_basket(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<EvaluateBasketRequest>,
) -> Result<NoStore<Data<EvaluationResponse>>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    let trial = service.try_basket(&tenant, &principal, &input.into()).await?;
    Ok(NoStore(Data { data: trial.into() }))
}
