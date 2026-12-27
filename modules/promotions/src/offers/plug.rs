//! Phần cắm vào `orders` (`orders::api::Discounts`): khoản giảm cho giỏ, cho phí giao, và lượt dùng.
//!
//! **Không lộ mã nào tồn tại.** Mã không có, hết hạn, đã tắt, hết lượt, không dành cho người này, chưa đủ điều kiện: cùng một câu `not_usable`, và đều tính là một lần đoán sai. Chỉ
//! hai trường hợp nói rõ hơn: mã đúng nhưng thua một khoản lợi hơn (`not_combined`), và chương trình vốn đã hiện công khai.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use orders::api::{
    AppliedDiscount, DiscountAnswer, DiscountOffer, DiscountQuery, DiscountUse, Discounts,
    Reduction, RefusedCode,
};
use uuid::Uuid;

use super::{Buyer, Line, Ready};
use crate::codes::normalized;
use crate::engine::explain::{Language, sentence};
use crate::engine::{Basket, Cut, Reason, Rule, Step, again, needs, shipping};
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
    if refused.is_empty() {
        return None;
    }
    // Một mã không dùng được là đủ nói câu đó: nói theo mã đứng đầu danh sách thì câu trả lời đổi theo mã nào có thật.
    let lost = refused.iter().all(|one| one.reason == Reason::NotCombined.as_str());
    Some(if lost { code_not_combined() } else { code_not_usable() })
}

/// Các mã bị từ chối đúng thứ tự đã gõ, mỗi kiểu gõ một dòng: thứ tự hay số dòng khác đi là nói ra mã nào có thật.
fn as_typed(refused: Vec<RefusedCode>, codes: &[String]) -> Vec<RefusedCode> {
    let known: HashMap<String, String> =
        refused.into_iter().map(|one| (normalized(&one.code), one.reason)).collect();
    let told = |code: &String| Some(RefusedCode::new(code, known.get(&normalized(code))?.clone()));
    codes.iter().filter_map(told).collect()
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
        everyone: line.everyone_minor,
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

    /// Khoản giảm trên tiền hàng với các mã `codes`, và mã nào bị từ chối vì sao.
    async fn goods_answer(
        &self,
        tenant: &TenantContext,
        query: &DiscountQuery<'_>,
        codes: &[String],
    ) -> Result<(Vec<DiscountOffer>, Vec<RefusedCode>), Error> {
        let ready = self.ready_for(tenant, query, codes).await?;
        let steps = ready.goods()?;
        let mut refused: Vec<RefusedCode> =
            ready.unknown.iter().map(|code| RefusedCode::new(code, NOT_USABLE)).collect();
        for step in &steps {
            let why = step.result.as_ref().err().copied();
            refuse(&ready, step.rule, why, &mut refused);
        }
        // Mã của phí giao: chưa biết phí nên chưa giảm gì, nhưng thiếu điều kiện khác thì biết ngay.
        for (at, rule) in ready.rules.iter().enumerate() {
            if rule.benefit.is_on_shipping() {
                refuse(&ready, at, needs(&ready.basket, rule)?, &mut refused);
            }
        }
        let language = Language::of(query.locale);
        let offers = steps.iter().filter_map(|step| {
            step.result.as_ref().ok().map(|cut| offer(&ready, step.rule, cut, language))
        });
        Ok((offers.collect(), as_typed(refused, codes)))
    }

    async fn goods_offers(
        &self,
        tenant: &TenantContext,
        query: DiscountQuery<'_>,
    ) -> Result<DiscountAnswer, Error> {
        if !self.serves(tenant).await? {
            let refused: Vec<RefusedCode> =
                query.codes.iter().map(|code| RefusedCode::new(code, NOT_USABLE)).collect();
            return match refusal(&refused).filter(|_| !query.preview) {
                Some(error) => Err(error),
                None => Ok(DiscountAnswer::new(Vec::new()).refusing(refused)),
            };
        }
        let (guesser, codes) = (query.guesser, query.codes);
        let mut wait = self.guesses.enter(tenant, guesser, codes).await?;
        let mut answer = None;
        if wait.is_none() {
            let found = self.goods_answer(tenant, &query, codes).await;
            if !codes.is_empty() {
                if let Ok((_, refused)) = &found {
                    wait = self.guesses.judge(tenant, guesser, guessed(refused)).await?;
                }
                self.guesses.leave(tenant, guesser, codes).await?;
            }
            answer = Some(found?);
        }
        let (offers, refused) = match (wait, answer) {
            (Some(seconds), _) if !query.preview => return Err(too_many_attempts(seconds)),
            (None, Some(answer)) => answer,
            // Bỏ hết những gì vừa biết về các mã, tính như không gõ mã nào.
            _ => {
                let (offers, _) = self.goods_answer(tenant, &query, &[]).await?;
                (offers, codes.iter().map(|code| RefusedCode::new(code, TOO_MANY)).collect())
            }
        };
        if let Some(error) = refusal(&refused).filter(|_| !query.preview) {
            return Err(error);
        }
        Ok(DiscountAnswer::new(offers).refusing(refused))
    }

    async fn fee_answer(
        &self,
        tenant: &TenantContext,
        query: &DiscountQuery<'_>,
        locked: bool,
        applied: &[AppliedDiscount],
        fee: i64,
    ) -> Result<(Vec<DiscountOffer>, Vec<RefusedCode>), Error> {
        let mut ready = self.ready_for(tenant, query, query.codes).await?;
        let taken: Vec<Uuid> = applied
            .iter()
            .filter_map(|one| from_reference(one.reference.as_deref()?))
            .map(|(program, _)| program)
            .collect();
        // Áp lại đúng những khoản đơn đang có trên tiền hàng: quà đã tặng chiếm chỗ trong hạn mức của phí giao. Không chọn lại: thiếu mã đã bị từ chối thì có thể chọn ra bộ khác.
        let goods = again(&ready.basket, &ready.rules, |rule| taken.contains(&rule.id))?;
        if locked {
            // Người đang bị khoá thì không mã phí giao nào được mở.
            for rule in ready.rules.iter_mut().filter(|rule| rule.benefit.is_on_shipping()) {
                if rule.code.is_some() {
                    rule.closed = Some(Reason::NotForBuyer);
                }
            }
        }
        let steps: Vec<Step> = shipping(&ready.basket, &ready.rules, &goods, fee)?;
        // `orders` chỉ hỏi lại mã chưa bị từ chối; mã nay không mở được gì (vừa hết hạn, hay bên gọi hỏi thẳng) thì cũng là một lần gõ sai.
        let mut refused: Vec<RefusedCode> =
            ready.unknown.iter().map(|code| RefusedCode::new(code, NOT_USABLE)).collect();
        for step in &steps {
            // Lý do gì cũng nêu: mã đã hỏng ở bước trước thì không được hỏi lại, nên mã hỏng ở đây là vừa hỏng xong (đơn khác vừa lấy lượt cuối).
            if let Err(reason) = step.result {
                refuse(&ready, step.rule, Some(reason), &mut refused);
            }
        }
        if locked {
            // Mã nào vừa không được mở thì phải nói ra: người mua không được lặng lẽ mất khoản họ đang có.
            refused = refused.iter().map(|one| RefusedCode::new(&one.code, TOO_MANY)).collect();
        }
        let language = Language::of(query.locale);
        let offers = steps.iter().filter_map(|step| {
            step.result.as_ref().ok().map(|cut| offer(&ready, step.rule, cut, language))
        });
        Ok((offers.collect(), as_typed(refused, query.codes)))
    }

    async fn fee_offers(
        &self,
        tenant: &TenantContext,
        query: DiscountQuery<'_>,
        applied: &[AppliedDiscount],
        fee: i64,
    ) -> Result<DiscountAnswer, Error> {
        if !self.serves(tenant).await? {
            return Ok(DiscountAnswer::new(Vec::new()));
        }
        // `orders` chỉ hỏi mã mà bước trước không từ chối, nên đang bị khoá nghĩa là khoá vừa đóng giữa hai bước (thẻ khác, người khác cùng địa chỉ).
        let mut wait = match query.codes.is_empty() {
            true => None,
            false => self.guesses.locked(tenant, query.guesser).await?,
        };
        let mut answer = None;
        if wait.is_none() {
            let found = self.fee_answer(tenant, &query, false, applied, fee).await?;
            if !found.1.is_empty() {
                wait = self.guesses.judge(tenant, query.guesser, guessed(&found.1)).await?;
            }
            answer = Some(found);
        }
        let (offers, refused) = match (wait, answer) {
            (Some(seconds), _) if !query.preview => return Err(too_many_attempts(seconds)),
            (None, Some(answer)) => answer,
            _ => self.fee_answer(tenant, &query, true, applied, fee).await?,
        };
        if let Some(error) = refusal(&refused).filter(|_| !query.preview) {
            return Err(error);
        }
        Ok(DiscountAnswer::new(offers).refusing(refused))
    }
}

/// Mã không nói lên điều gì: chỉ chúng mới tính là đoán sai.
fn guessed(refused: &[RefusedCode]) -> impl Iterator<Item = &String> {
    refused.iter().filter(|one| one.reason == NOT_USABLE).map(|one| &one.code)
}

/// Ghi lý do cho các mã của chương trình `at`; `why` rỗng: nó áp dụng, hay còn chờ biết phí giao.
fn refuse(ready: &Ready, at: usize, why: Option<Reason>, refused: &mut Vec<RefusedCode>) {
    if let (Some(code), Some(why)) = (&ready.rules[at].code, why) {
        refused.push(RefusedCode::new(code, told(why, ready.open[at])));
    }
    for one in &ready.spare[at] {
        // Mã còn dùng được mà thua mã khác của chính chương trình đó. Chương trình không dùng được thì mỗi mã nói phần mình được nói: gõ mã công khai cạnh một mã riêng không làm lộ mã riêng.
        let own = match one.alive {
            true => why.map_or(Reason::NotCombined.as_str(), |why| told(why, one.open)),
            false => NOT_USABLE,
        };
        refused.push(RefusedCode::new(&one.code, own));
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
