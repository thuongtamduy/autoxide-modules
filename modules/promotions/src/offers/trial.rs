//! Nhân viên thử một giỏ hàng: chương trình nào áp dụng, theo thứ tự nào, bớt bao nhiêu, và mỗi chương trình không áp dụng thì vì sao. Thử được cả bản nháp trước khi bật.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use catalog::api::{ListPrice, PriceQuery, VariantInfo};
use customers::api::Customer;
use modules_common::scope;
use orders::api::Typist;
use uuid::Uuid;

use super::plug::TOO_MANY;
use super::{Buyer, Line};
use crate::engine::explain::{Language, sentence};
use crate::engine::{Step, shipping};
use crate::permissions::PROMOTIONS_READ;
use crate::service::PromotionService;
use crate::sums::{AMOUNT_MAX, add, less, times};
use crate::text;

const LINES_MAX: usize = 100;
const QUANTITY_MAX: i64 = 100_000;
const CODES_MAX: usize = 10;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TrialInput {
    pub org_id: Uuid,
    /// (biến thể, số lượng).
    pub lines: Vec<(Uuid, i64)>,
    pub codes: Vec<String>,
    pub customer_id: Option<Uuid>,
    pub first_order: Option<bool>,
    pub shipping_fee_minor: Option<i64>,
    pub program_id: Option<Uuid>,
    pub locale: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrialLine {
    pub variant_id: Uuid,
    pub quantity: i64,
    pub amount: i64,
    pub normal: i64,
    pub discount: i64,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrialStep {
    pub program_id: Uuid,
    pub title: String,
    pub on_shipping: bool,
    /// `None`: áp dụng.
    pub reason: Option<&'static str>,
    pub base: i64,
    pub amount: i64,
    pub lines: Vec<(Uuid, i64)>,
    pub lowered: Vec<&'static str>,
    pub over: i64,
    pub explanation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Trial {
    pub currency: Currency,
    pub lines: Vec<TrialLine>,
    /// Không bán được ở đây lúc này, hay giá chưa gồm thuế.
    pub left_out: Vec<Uuid>,
    pub steps: Vec<TrialStep>,
    pub refused_codes: Vec<(String, &'static str)>,
    pub goods: i64,
    pub discount: i64,
    pub shipping: i64,
    pub shipping_discount: i64,
    pub total: i64,
}

fn check(input: &TrialInput) -> Result<(), Error> {
    let mut problems = Vec::new();
    if input.lines.is_empty() || input.lines.len() > LINES_MAX {
        let problem = FieldError::new("lines", "length", "must have 1 to {max} lines");
        problems.push(problem.with_param("max", LINES_MAX));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (at, (variant, quantity)) in input.lines.iter().enumerate() {
        let field = format!("lines.{at}.quantity");
        text::range(&field, *quantity, 1, QUANTITY_MAX, &mut problems);
        if !seen.insert(variant) {
            let field = format!("lines.{at}.variant_id");
            problems.push(FieldError::new(field, "repeated", "must appear once"));
        }
    }
    if input.codes.len() > CODES_MAX {
        let problem = FieldError::new("codes", "length", "must have at most {max} codes");
        problems.push(problem.with_param("max", CODES_MAX));
    }
    if let Some(fee) = input.shipping_fee_minor {
        text::range("shipping_fee_minor", fee, 0, AMOUNT_MAX, &mut problems);
    }
    text::finish(problems)
}

fn no_customer() -> Error {
    let text = FieldError::new("customer_id", "not_found", "is not a customer");
    Error::validation(vec![text])
}

impl PromotionService {
    /// Giá gồm thuế, lúc này, của các dòng bán ở nút `org`, đúng cách `orders` hỏi giá: bán ở gốc thì mỗi hàng theo giá của nút hàng đó.
    pub(crate) async fn priced(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        currency: Currency,
        buyer: Option<&Customer>,
        wanted: &[(Uuid, i64)],
    ) -> Result<Vec<(VariantInfo, ListPrice, Line)>, Error> {
        let ids: Vec<Uuid> = wanted.iter().map(|(id, _)| *id).collect();
        let infos = self.catalog.variants(tenant, &ids, None).await?;
        let infos: HashMap<Uuid, VariantInfo> =
            infos.into_iter().map(|info| (info.id, info)).collect();
        let mut groups: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for info in infos.values().filter(|info| info.sellable && !info.restricted) {
            let at = if org == scope::root(tenant) { info.org_id } else { org };
            groups.entry(at).or_default().push(info.id);
        }
        let mut prices: HashMap<Uuid, ListPrice> = HashMap::new();
        // Giá của hạng hội viên là quyền lợi của một chương trình khuyến mại: hạn mức đo từ giá mọi người đang trả, như `orders`.
        let mut usual: HashMap<Uuid, (i64, i64)> = HashMap::new();
        let rewarded = buyer.filter(|buyer| buyer.reward_price_list_id().is_some());
        // Hàng luật không cho khuyến mại thì giá hạng không áp dụng: ai cũng trả giá chung.
        let mut plain: BTreeSet<Uuid> = BTreeSet::new();
        if let Some(buyer) = rewarded {
            let conditions = self.catalog.sale_conditions(tenant, &ids, None).await?;
            let known = conditions.iter().filter(|one| buyer.price_list_for(&one.groups).is_some());
            let known: BTreeSet<Uuid> = known.map(|one| one.variant_id).collect();
            plain.extend(ids.iter().filter(|id| !known.contains(id)));
        }
        let rewarded = rewarded.is_some();
        for (at, ids) in &groups {
            let mut query = PriceQuery::new(OrgId::from_uuid(*at), currency, ids);
            if rewarded {
                let found = self.catalog.list_prices(tenant, query).await?;
                prices.extend(
                    found
                        .iter()
                        .filter(|price| plain.contains(&price.variant_id))
                        .map(|price| (price.variant_id, *price)),
                );
                let found = found.into_iter().filter(|price| price.tax_included);
                usual.extend(found.map(|price| {
                    let usual = price.regular_minor.unwrap_or(price.amount_minor);
                    (price.variant_id, (usual.max(price.amount_minor), price.amount_minor))
                }));
            }
            if let Some(list) = buyer.and_then(Customer::price_list_id) {
                query = query.for_price_list(list);
            }
            let found = self.catalog.list_prices(tenant, query).await?;
            let found = found.into_iter().filter(|price| !plain.contains(&price.variant_id));
            prices.extend(found.map(|price| (price.variant_id, price)));
        }
        let mut lines = Vec::with_capacity(wanted.len());
        for (id, quantity) in wanted {
            let (Some(info), Some(price)) = (infos.get(id), prices.get(id)) else { continue };
            if !price.tax_included {
                continue;
            }
            // Kể cả khi giá đang trả là đợt giảm chung, rẻ hơn giá hạng.
            let before = price.regular_minor.max(usual.get(id).map(|(usual, _)| *usual));
            let everyone = usual.get(id).map(|(_, now)| times(currency, *now, *quantity));
            let before = before.map(|before| times(currency, before, *quantity));
            let line = Line {
                variant_id: *id,
                product_id: info.product_id,
                quantity: *quantity,
                amount: times(currency, price.amount_minor, *quantity)?,
                before: before.transpose()?,
                everyone: everyone.transpose()?,
                from_price_list: price.price_list_id.is_some() && !rewarded,
                tax_category: info.tax_category.clone(),
            };
            lines.push((info.clone(), *price, line));
        }
        Ok(lines)
    }

    pub(crate) async fn try_basket(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: &TrialInput,
    ) -> Result<Trial, Error> {
        let read = tenant.db().read_latest();
        principal.require_at(&read, &PROMOTIONS_READ, scope::target(input.org_id)).await?;
        check(input)?;
        let also = match input.program_id {
            Some(id) => Some(self.get_program(tenant, principal, id).await?),
            None => None,
        };
        // Nhân viên cũng không được dò mã ở đây.
        let typist = Typist::of(principal);
        let guesser = typist.guesser(None);
        let currency = self.catalog.currency(tenant).await?;
        let (mut buyer, mut customer) = (Buyer::default(), None);
        if let Some(id) = input.customer_id {
            let known = self.customers.customers(tenant, &[id]).await?.remove(&id);
            let known = known.ok_or_else(no_customer)?;
            // Hồ sơ người gọi không xem được thì như không có: nhóm, bảng giá, lượt đã dùng của họ đều đọc ra được từ câu trả lời.
            if !scope::allows(principal, &read, &customers::api::READ, known.org_id.as_uuid())
                .await?
            {
                return Err(no_customer());
            }
            buyer.customer_id = Some(known.id);
            customer = Some(known);
        }
        buyer.first_order = input.first_order;
        let customer = customer.as_ref();
        let priced = self.priced(tenant, input.org_id, currency, customer, &input.lines).await?;
        let lines: Vec<Line> = priced.into_iter().map(|(_, _, line)| line).collect();
        let (org, codes) = (input.org_id, &input.codes);
        let mut limited = self.guesses.enter(tenant, guesser, codes).await?.is_some();
        let mut ready = None;
        if !limited {
            let found = self.ready(tenant, org, currency, buyer, &lines, codes, also.clone()).await;
            if !codes.is_empty() {
                if let Ok(found) = &found {
                    // Mã mở được chương trình nào thì lý do nằm ở bước của chương trình đó: nhân viên được xem chương trình.
                    limited = self.guesses.judge(tenant, guesser, &found.unknown).await?.is_some();
                }
                self.guesses.leave(tenant, guesser, codes).await?;
            }
            ready = Some(found?);
        }
        let ready = match ready.filter(|_| !limited) {
            Some(ready) => ready,
            None => self.ready(tenant, org, currency, buyer, &lines, &[], also).await?,
        };
        let goods = ready.goods()?;
        let fee = input.shipping_fee_minor.unwrap_or_default();
        let on_fee = shipping(&ready.basket, &ready.rules, &goods, fee)?;

        // Không chương trình nào thì `basket` rỗng: các dòng vẫn phải có trong câu trả lời.
        let mut off: HashMap<Uuid, i64> = HashMap::new();
        for cut in goods.iter().filter_map(|step| step.result.as_ref().ok()) {
            for (at, amount) in &cut.lines {
                let total = off.entry(ready.basket.items[*at].variant_id).or_default();
                *total = add(currency, [*total, *amount])?;
            }
        }
        let mut answer = Vec::with_capacity(lines.len());
        for line in &lines {
            let discount = off.get(&line.variant_id).copied().unwrap_or_default();
            answer.push(TrialLine {
                variant_id: line.variant_id,
                quantity: line.quantity,
                amount: line.amount,
                normal: line.before.unwrap_or(line.amount).max(line.amount),
                discount,
                total: less(currency, line.amount, discount)?,
            });
        }
        let taken = |steps: &[Step]| {
            add(currency, steps.iter().filter_map(|step| Some(step.result.as_ref().ok()?.amount)))
        };
        let (discount, shipping_discount) = (taken(&goods)?, taken(&on_fee)?);
        let whole = add(currency, lines.iter().map(|line| line.amount))?;
        let language = Language::of(input.locale.as_deref());
        let steps: Vec<TrialStep> = goods
            .iter()
            .chain(&on_fee)
            .map(|step| {
                let rule = &ready.rules[step.rule];
                let cut = step.result.as_ref().ok();
                let of_line = |(at, off): &(usize, i64)| (ready.basket.items[*at].variant_id, *off);
                TrialStep {
                    program_id: rule.id,
                    title: rule.title.clone(),
                    on_shipping: rule.benefit.is_on_shipping(),
                    reason: step.result.as_ref().err().map(|reason| reason.as_str()),
                    base: cut.map_or(0, |cut| cut.base),
                    amount: cut.map_or(0, |cut| cut.amount),
                    lines: cut
                        .map(|cut| cut.lines.iter().map(of_line).collect())
                        .unwrap_or_default(),
                    lowered: cut
                        .map(|cut| cut.lowered.iter().map(|one| one.as_str()).collect())
                        .unwrap_or_default(),
                    over: cut.map_or(0, |cut| cut.over),
                    explanation: cut.map(|cut| sentence(rule, cut, currency, language)),
                }
            })
            .collect();
        let refused = match limited {
            true => input.codes.iter().map(|code| (code.clone(), TOO_MANY)).collect(),
            false => {
                let unknown = ready.unknown.iter();
                let unknown = unknown.map(|code| (code.clone(), super::plug::NOT_USABLE));
                let spare = ready.spare.iter().flatten().map(|one| {
                    let combined = crate::engine::Reason::NotCombined.as_str();
                    (one.code.clone(), if one.alive { combined } else { super::plug::NOT_USABLE })
                });
                unknown.chain(spare).collect()
            }
        };
        let here: Vec<Uuid> = lines.iter().map(|line| line.variant_id).collect();
        let left_out = input.lines.iter().map(|(id, _)| *id).filter(|id| !here.contains(id));
        Ok(Trial {
            currency,
            lines: answer,
            left_out: left_out.collect(),
            steps,
            refused_codes: refused,
            goods: whole,
            discount,
            shipping: fee,
            shipping_discount,
            total: less(
                currency,
                add(currency, [whole, fee])?,
                add(currency, [discount, shipping_discount])?,
            )?,
        })
    }
}
