//! Trước khi bật: chương trình có đúng luật không, thiếu gì, căn cứ nào. Module không nộp hồ sơ thay ai: chỉ nhắc, giữ lời khai, và chặn thứ chắc chắn sai.
//!
//! Phép kiểm ở đây xem CHƯƠNG TRÌNH; giá thật của từng món thì chỉ lúc tính giỏ mới biết, và `engine` giữ trần ở đó.

use std::collections::BTreeSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use modules_common::{caller, scope};
use uuid::Uuid;

use super::input::benefit_of;
use super::service::{save, targets_of};
use super::{Target, from_json};
use crate::engine::{Benefit, TierPrice};
use crate::entity::{Code, Program, status, trigger};
use crate::errors::{program_finished, program_not_found};
use crate::events::{ProgramSnapshot, ProgramUpdated, program_subject};
use crate::law::{self, Basis, Form, NO_EXEMPTION};
use crate::permissions::PROMOTIONS_PUBLISH;
use crate::service::{PromotionService, UNIT, day_of, lock_program, next_version, unchanged};
use crate::settings::seller;
use crate::text;

/// Một điều phải xem trước khi bật.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Finding {
    /// Chưa sửa thì không bật được; `false`: chỉ nhắc.
    pub blocks: bool,
    /// Mã, và phải sửa gì: câu ở dạng lỗi để lệnh bật trả được bản dịch của nó.
    pub problem: FieldError,
    pub basis: Option<&'static Basis>,
}

/// Lời khai với pháp luật, do người có quyền bật ghi.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LegalInput {
    pub exemption: Option<String>,
    pub exemption_reference: Option<String>,
    pub notified_on: Option<Date>,
    pub notice_reference: Option<String>,
}

/// Phần vạn cao nhất mà chương trình chắc chắn cho, biết được khi chưa có giỏ nào; `None`: tuỳ giá của hàng.
fn promised(benefit: &Benefit, own_gifts: bool) -> Option<i64> {
    match benefit {
        Benefit::Percent(share) => Some((*share).into()),
        Benefit::Tiers { steps, .. } => steps
            .iter()
            .filter_map(|step| match step.price {
                TierPrice::Percent(share) => Some(i64::from(share)),
                TierPrice::Each(_) => None,
            })
            .max(),
        // Món được giảm vẫn thu tiền: là giảm giá của chính món đó.
        Benefit::BuyGet { percent, .. } if !benefit.is_gift() => Some((*percent).into()),
        // Tặng cùng thứ hàng: giá món tặng bằng giá món mua, nên tỉ lệ là của số lượng. Làm tròn LÊN: lố một phần vạn cũng là lố.
        Benefit::BuyGet { buy, get, percent, .. } if own_gifts => {
            let value = get.saturating_mul((*percent).into());
            Some(value.checked_add(buy - 1)? / buy)
        }
        _ => None,
    }
}

/// [`promised`] nói hết mức giảm cao nhất: không phần nào tuỳ giá của hàng.
fn is_known(benefit: &Benefit, own_gifts: bool) -> bool {
    let priced = match benefit {
        Benefit::Tiers { steps, .. } => {
            steps.iter().any(|step| matches!(step.price, TierPrice::Each(_)))
        }
        _ => false,
    };
    !priced && promised(benefit, own_gifts).is_some()
}

/// Mọi ngày `program` chạy đều nằm trong một đợt khuyến mại tập trung.
fn all_in_periods(program: &Program) -> Result<bool, Error> {
    let (mut day, last) = (day_of(program.starts_at), last_day(program));
    while day <= last {
        if !law::in_period(day)? {
            return Ok(false);
        }
        let Some(next) = day.succ() else { return Ok(false) };
        day = next;
    }
    Ok(true)
}

/// Ngày cuối cùng còn áp dụng: giờ kết thúc không tính, nên hết lúc 0 giờ là hết từ hôm trước.
fn last_day(program: &Program) -> Date {
    let end = program.ends_at;
    let last = end.checked_sub(autoxide_kernel::time::Duration::from_micros(1));
    day_of(last.unwrap_or(end))
}

impl PromotionService {
    /// Mọi điều phải xem của `program`, điều chặn đứng trước.
    pub(crate) async fn findings(
        &self,
        tenant: &TenantContext,
        program: &Program,
    ) -> Result<Vec<Finding>, Error> {
        let now = Timestamp::now();
        let mut found = Vec::new();
        let mut add = |blocks, problem, basis| found.push(Finding { blocks, problem, basis });
        if now >= program.ends_at {
            let problem = FieldError::new(
                "program",
                "already_over",
                "The end is in the past: set a later one.",
            );
            add(true, problem, None);
        }
        let read = tenant.db().read_latest();
        if program.trigger == trigger::CODE {
            let find = read.find::<Code>().filter(Code::PROGRAM_ID.eq(program.id));
            if !find.filter(Code::ACTIVE.eq(true)).exists().await? {
                let problem = FieldError::new(
                    "program",
                    "no_codes",
                    "Nobody can use it yet: it asks for a code and has none.",
                );
                add(false, problem, None);
            }
        }
        if !self.config.law {
            return Ok(found);
        }
        let pack = law::pack()?;
        let benefit = benefit_of(program)?;
        let form = Form::of(&benefit);
        let first = day_of(program.starts_at.max(now));
        let (usual, basis) = law::plain_cap(form, first)?;
        let exemption = law::exemption(&program.exemption)?;
        let own_gifts = from_json::<Vec<Target>>(&program.gifts)?.is_empty();
        let above = promised(&benefit, own_gifts).filter(|share| *share > usual.into());
        // Hạn mức của ngày khắt khe nhất trong thời gian chạy.
        let mut cap = law::cap(form, &program.exemption, first)?;
        if exemption.is_some_and(|one| one.within_periods) && !all_in_periods(program)? {
            cap = Some(usual);
        }
        if let (Some(share), Some(cap)) = (above, cap)
            && share > cap.into()
        {
            let problem = FieldError::new(
                "program",
                "above_legal_limit",
                "It gives more than the law allows on at least one of its days: give less, change the days, or record why it may (`exemption`).",
            );
            add(self.config.enforce, problem, Some(basis));
        } else if let Some(one) = exemption.filter(|one| one.within_periods)
            && !all_in_periods(program)?
            && !is_known(&benefit, own_gifts)
        {
            // Mức giảm tuỳ giá của hàng nên không so trước được: ngoài đợt thì hạn mức về mức thường, và người mua mất phần đã hứa giữa chừng.
            let problem = FieldError::new(
                "program",
                "outside_periods",
                "It claims a period with a higher limit, but some of its days are in none: let it run only on days of such a period, or drop the exemption.",
            );
            add(self.config.enforce, problem, Some(&one.basis));
        }
        if let Some(one) = exemption
            && one.needs_reference
            && program.exemption_reference.is_none()
        {
            let problem = FieldError::new(
                "program",
                "exemption_without_reference",
                "Give the document that allows the exemption (`exemption_reference`).",
            );
            add(true, problem, Some(&one.basis));
        }
        let (needs_notice, basis) = law::notice(form, first)?;
        if needs_notice && program.notified_on.is_none_or(|day| day >= first) {
            let problem = FieldError::new(
                "program",
                "notice_missing",
                "The authorities have to be notified before it starts: do it, then record the day (`notified_on`).",
            );
            add(true, problem, Some(basis));
        }
        let chain = scope::chain(&read, tenant, program.org_id).await?;
        if !seller(&read, &chain).await?.is_complete() {
            let problem = FieldError::new(
                "program",
                "seller_missing",
                "Set who runs the promotion in the settings of the unit: `seller_name`, `seller_address`, `seller_phone` and `area` are shown to buyers.",
            );
            add(true, problem, Some(&pack.duties.disclosure));
        }
        let limited = program.max_uses.is_some() || program.budget_minor.is_some();
        if limited && !program.listed && program.terms.is_none() {
            let problem = FieldError::new(
                "program",
                "limit_not_announced",
                "It has a limit on uses or money that buyers are not told: list it or write the limit into the terms.",
            );
            add(false, problem, Some(&pack.duties.limits));
        }
        if let Some(basis) = self.banned_target(tenant, program, first).await? {
            let problem = FieldError::new(
                "program",
                "goods_not_promotable",
                "Something it names may not be promoted. Goods like that never get a discount, so take them out.",
            );
            add(true, problem, Some(basis));
        }
        found.sort_by_key(|one| !one.blocks);
        Ok(found)
    }

    /// Một sản phẩm hay biến thể nêu đích danh mà luật không cho khuyến mại. Danh mục, thương hiệu thì không xét ở đây: hàng cấm trong đó tự bị bỏ qua lúc tính.
    async fn banned_target(
        &self,
        tenant: &TenantContext,
        program: &Program,
        day: Date,
    ) -> Result<Option<&'static Basis>, Error> {
        let excluded: BTreeSet<Target> =
            from_json::<Vec<Target>>(&program.exclude)?.into_iter().collect();
        let named = targets_of(program)?;
        let named = named.iter().filter(|one| !excluded.contains(one));
        let (mut products, mut variants) = (Vec::new(), BTreeSet::new());
        for target in named {
            match target.kind.as_str() {
                "product" => products.push(target.id),
                "variant" => {
                    variants.insert(target.id);
                }
                _ => {}
            }
        }
        for ids in products.chunks(catalog::api::MAX_IDS) {
            let found = self.catalog.products(tenant, ids).await?;
            // Nhóm hàng là của sản phẩm, nên một biến thể là đủ.
            variants.extend(found.iter().filter_map(|info| info.variant_ids.first()));
        }
        let variants: Vec<Uuid> = variants.into_iter().collect();
        for ids in variants.chunks(catalog::api::MAX_IDS) {
            for one in self.catalog.sale_conditions(tenant, ids, None).await? {
                if let Some(basis) = law::ban_of(&one.groups, day)? {
                    return Ok(Some(basis));
                }
            }
        }
        Ok(None)
    }

    pub(crate) async fn check_program(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(Program, Vec<Finding>), Error> {
        let program = self.get_program(tenant, principal, id).await?;
        let found = self.findings(tenant, &program).await?;
        Ok((program, found))
    }

    /// Ghi lời khai với pháp luật. Chỉ một người tự tay làm: đây là lời cam đoan của cửa hàng, không phải việc của AI hay một chương trình.
    pub(crate) async fn record_legal(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: LegalInput,
        expected: Option<Timestamp>,
    ) -> Result<Program, Error> {
        self.get_program(tenant, principal, id).await?;
        if !caller::is_person(principal) || principal.api_key_id().is_some() {
            return Err(Error::forbidden(
                "promotions.person_required",
                "Only a signed-in person may state this: it is a declaration of the shop about the law.",
            ));
        }
        let mut problems = Vec::new();
        let exemption = input.exemption.as_deref().unwrap_or(NO_EXEMPTION);
        let known: Vec<&str> = std::iter::once(NO_EXEMPTION)
            .chain(law::pack()?.exemptions.iter().map(|one| one.code.as_str()))
            .collect();
        let exemption = &text::choice("exemption", exemption, &known, &mut problems);
        let raw = input.exemption_reference.as_deref();
        let reference = &text::optional("exemption_reference", raw, 300, &mut problems);
        let raw = input.notice_reference.as_deref();
        let notice = &text::optional("notice_reference", raw, 200, &mut problems);
        if input.notified_on.is_some_and(|day| day > day_of(Timestamp::now())) {
            problems.push(FieldError::new("notified_on", "future", "must not be in the future"));
        }
        text::finish(problems)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_program(&transaction, id).await?;
            let (permission, org) = (&PROMOTIONS_PUBLISH, before.org_id);
            UNIT.require_write_at(principal, &transaction, permission, org, program_not_found)
                .await?;
            unchanged(expected, before.updated_at)?;
            // Đổi trong lúc chạy là đổi hạn mức của đơn đang đặt mà không ai kiểm lại.
            match before.status.as_str() {
                status::DRAFT | status::PAUSED => {}
                status::ENDED => return Err(program_finished()),
                _ => return Err(crate::errors::program_running()),
            }
            let after = Program {
                exemption: exemption.clone(),
                exemption_reference: reference.clone().filter(|_| exemption != NO_EXEMPTION),
                notified_on: input.notified_on,
                notice_reference: notice.clone(),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            save(&transaction, &after).await?;
            let change = Change::updated(ProgramSnapshot::of(&before), ProgramSnapshot::of(&after));
            let (actor, subject) = (Actor::from(principal), program_subject(id));
            let event = ProgramUpdated(change);
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sums::WHOLE;

    #[test]
    fn ti_le_mua_tang_lam_tron_len() {
        let of = |buy, get, percent| {
            promised(&Benefit::BuyGet { buy, get, percent, max_sets: None }, true).unwrap()
        };
        assert_eq!(of(1, 1, WHOLE), 10_000, "mua 1 tặng 1 là 100%");
        assert_eq!(of(2, 1, WHOLE), 5_000, "mua 2 tặng 1 vừa đúng 50%");
        assert_eq!(of(1, 1, 5_000), 5_000, "món thứ hai nửa giá");
        assert_eq!(of(3, 2, WHOLE), 6_667);
        assert_eq!(of(7, 3, WHOLE), 4_286);
        assert_eq!(
            of(7, 3, 9_999),
            9_999,
            "món thứ tám giảm 99,99% là giảm giá món đó, không phải quà"
        );
        let gift = Benefit::BuyGet { buy: 1, get: 1, percent: WHOLE, max_sets: None };
        assert_eq!(promised(&gift, false), None, "món tặng khác thì tuỳ giá");
    }
}
