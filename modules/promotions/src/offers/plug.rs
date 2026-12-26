//! Phần cắm vào `orders` (`orders::api::Discounts`): khoản giảm cho giỏ, cho phí giao, và lượt dùng.
//!
//! **Không lộ mã nào tồn tại.** Mã không có, hết hạn, đã tắt, hết lượt, không dành cho người này, chưa đủ điều kiện: cùng một câu `not_usable`, và đều tính là một lần đoán sai. Chỉ
//! hai trường hợp nói rõ hơn: mã đúng nhưng thua một khoản lợi hơn (`not_combined`), và chương trình vốn đã hiện công khai.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use orders::api::{
    AppliedDiscount, DiscountAnswer, DiscountOffer, DiscountQuery, DiscountUse, Discounts,
    Reduction, RefusedCode,
};
use uuid::Uuid;

use super::{Buyer, Line, Ready};
use crate::engine::explain::{Language, sentence};
use crate::engine::{Basket, Cut, Reason, Rule, Step, needs, shipping};
use crate::errors::{code_not_combined, code_not_usable, too_many_attempts};
use crate::service::PromotionService;
use crate::uses::{from_reference, reference};

pub(crate) const NOT_USABLE: &str = "not_usable";
pub(crate) const TOO_MANY: &str = "too_many_attempts";

pub(crate) struct Plug(pub(crate) Arc<PromotionService>);

/// Lý do nói ra được cho người gõ mã.
pub(crate) fn told(reason: Reason, listed: bool) -> &'static str {
    match reason {
        // Mã đúng: các khoản khác đã lấy hết phần giảm được, hay lợi hơn.
        Reason::NotCombined | Reason::NothingLeft => Reason::NotCombined.as_str(),
        Reason::NoDeliveryFee => reason.as_str(),
        _ if listed => reason.as_str(),
        _ => NOT_USABLE,
    }
}

/// Lúc đặt thật, mã không dùng được là lỗi.
fn refusal(refused: &[RefusedCode]) -> Option<Error> {
    let first = refused.first()?;
    Some(if first.reason == Reason::NotCombined.as_str() {
        code_not_combined()
    } else {
        code_not_usable()
    })
}

fn buyer(query: &DiscountQuery<'_>) -> Buyer {
    Buyer { customer_id: query.customer_id, user_id: query.user_id, first_order: query.first_order }
}

fn lines(query: &DiscountQuery<'_>) -> Vec<Line> {
    let lines = query.lines.iter().map(|line| Line {
        variant_id: line.variant_id,
        product_id: line.product_id,
        quantity: line.quantity,
        amount: line.amount_minor,
        before: line.before_minor,
        from_price_list: line.from_price_list,
        tax_category: line.tax_category.clone(),
    });
    lines.collect()
}

fn offer(ready: &Ready, at: usize, cut: &Cut, language: Language) -> DiscountOffer {
    let (rule, basket): (&Rule, &Basket) = (&ready.rules[at], &ready.basket);
    let lines = match rule.benefit.is_on_shipping() {
        true => vec![(0, cut.amount)],
        false => cut.lines.iter().map(|(at, off)| (basket.positions[*at], *off)).collect(),
    };
    let label = match (&rule.title_en, language) {
        (Some(title), Language::English) => title,
        _ => &rule.title,
    };
    let offer = DiscountOffer::reducing(label, Reduction::Lines(lines))
        .with_reference(reference(rule.id, rule.code.as_ref().and(rule.code_id)))
        .explained(sentence(rule, cut, basket.currency, language), cut.base);
    match &rule.code {
        Some(code) => offer.with_code(code),
        None => offer,
    }
}

impl PromotionService {
    async fn ready_for(
        &self,
        tenant: &TenantContext,
        query: &DiscountQuery<'_>,
        codes: &[String],
    ) -> Result<Ready, Error> {
        let (org, buyer, lines) = (query.org_id.as_uuid(), buyer(query), lines(query));
        self.ready(tenant, org, query.currency, buyer, &lines, codes, None).await
    }

    async fn goods_offers(
        &self,
        tenant: &TenantContext,
        query: DiscountQuery<'_>,
    ) -> Result<DiscountAnswer, Error> {
        let counted = self.guesses.count(tenant, query.guesser, query.codes).await?;
        let limited = counted.retry_after;
        if let Some(seconds) = limited.filter(|_| !query.preview) {
            return Err(too_many_attempts(seconds));
        }
        let codes = if limited.is_some() { &[] } else { query.codes };
        let ready = self.ready_for(tenant, &query, codes).await?;
        let steps = ready.goods()?;
        let mut refused: Vec<RefusedCode> =
            ready.unknown.iter().map(|code| RefusedCode::new(code, NOT_USABLE)).collect();
        if limited.is_some() {
            refused.extend(query.codes.iter().map(|code| RefusedCode::new(code, TOO_MANY)));
        }
        let mut right = Vec::new();
        for step in &steps {
            let Some(code) = &ready.rules[step.rule].code else { continue };
            match step.result {
                Ok(_) => right.push(code.clone()),
                Err(reason) => {
                    refused.push(RefusedCode::new(code, told(reason, ready.listed[step.rule])))
                }
            }
        }
        // Mã của phí giao: chưa biết phí nên chưa giảm gì, nhưng thiếu điều kiện khác thì biết ngay.
        for (at, rule) in ready.rules.iter().enumerate() {
            let Some(code) = rule.code.as_ref().filter(|_| rule.benefit.is_on_shipping()) else {
                continue;
            };
            match needs(&ready.basket, rule)? {
                None => right.push(code.clone()),
                Some(reason) => {
                    refused.push(RefusedCode::new(code, told(reason, ready.listed[at])))
                }
            }
        }
        // Chỉ mã không nói lên điều gì mới tính là đoán sai.
        let open =
            refused.iter().filter(|one| ![NOT_USABLE, TOO_MANY].contains(&one.reason.as_str()));
        right.extend(open.map(|one| one.code.clone()));
        self.guesses.forgive(tenant, query.guesser, &counted, &right).await?;
        if let Some(error) = refusal(&refused).filter(|_| !query.preview) {
            return Err(error);
        }
        let language = Language::of(query.locale);
        let offers = steps.iter().filter_map(|step| {
            step.result.as_ref().ok().map(|cut| offer(&ready, step.rule, cut, language))
        });
        Ok(DiscountAnswer::new(offers.collect()).refusing(refused))
    }

    async fn fee_offers(
        &self,
        tenant: &TenantContext,
        query: DiscountQuery<'_>,
        applied: &[AppliedDiscount],
        fee: i64,
    ) -> Result<DiscountAnswer, Error> {
        // Quá mức thì `goods_offers` vừa từ chối mọi mã: không được mở mã nào ở đây.
        let limited =
            !query.codes.is_empty() && self.guesses.is_limited(tenant, query.guesser).await?;
        let codes = if limited { &[] } else { query.codes };
        let ready = self.ready_for(tenant, &query, codes).await?;
        let taken: Vec<Uuid> = applied
            .iter()
            .filter_map(|one| from_reference(one.reference.as_deref()?))
            .map(|(program, _)| program)
            .collect();
        // Tính lại đúng những khoản đơn đang có trên tiền hàng: quà đã tặng chiếm chỗ trong hạn mức của phí giao.
        let mut goods = ready.goods()?;
        goods.retain(|step| taken.contains(&ready.rules[step.rule].id));
        let steps: Vec<Step> = shipping(&ready.basket, &ready.rules, &goods, fee)?;
        let mut refused = Vec::new();
        for step in &steps {
            let rule = &ready.rules[step.rule];
            // Mã thiếu điều kiện khác thì `goods_offers` đã nêu.
            if let (Some(code), Err(reason)) = (&rule.code, &step.result)
                && needs(&ready.basket, rule)?.is_none()
            {
                refused.push(RefusedCode::new(code, told(*reason, ready.listed[step.rule])));
            }
        }
        if let Some(error) = refusal(&refused).filter(|_| !query.preview) {
            return Err(error);
        }
        let language = Language::of(query.locale);
        let offers = steps.iter().filter_map(|step| {
            step.result.as_ref().ok().map(|cut| offer(&ready, step.rule, cut, language))
        });
        Ok(DiscountAnswer::new(offers.collect()).refusing(refused))
    }
}

#[autoxide_kernel::async_trait]
impl Discounts for Plug {
    async fn offers(
        &self,
        tenant: &TenantContext,
        query: DiscountQuery<'_>,
    ) -> Result<DiscountAnswer, Error> {
        self.0.goods_offers(tenant, query).await
    }

    async fn shipping(
        &self,
        tenant: &TenantContext,
        query: DiscountQuery<'_>,
        applied: &[AppliedDiscount],
        fee_minor: i64,
    ) -> Result<DiscountAnswer, Error> {
        self.0.fee_offers(tenant, query, applied, fee_minor).await
    }

    async fn take(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        uses: DiscountUse<'_>,
    ) -> Result<(), Error> {
        self.0.take_uses(tenant, order_id, uses).await
    }

    async fn release(&self, tenant: &TenantContext, order_id: Uuid) -> Result<(), Error> {
        self.0.release_uses(tenant, order_id).await
    }
}
