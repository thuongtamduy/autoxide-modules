//! Phần người ta khai của một chương trình, và phép kiểm không cần hỏi ai. Mọi lỗi báo một lần.

use std::collections::BTreeSet;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::{TARGET_KINDS, Target, TierInput, from_json};
use crate::engine::{Benefit, CountBy, Tier, TierPrice};
use crate::entity::{Program, count_by, kind, trigger};
use crate::sums::{AMOUNT_MAX, WHOLE};
use crate::text::{self, NAME_MAX};

const TERMS_MAX: usize = 10_000;
const TARGETS_MAX: usize = 500;
const GROUPS_MAX: usize = 100;
const TIERS_MAX: usize = 20;
const QUANTITY_MAX: i64 = 100_000;
const USES_MAX: i64 = 1_000_000_000;
const PRIORITY_MAX: i64 = 10_000;
/// Chương trình khuyến mại có hạn; quá chừng này gần như chắc là gõ nhầm năm.
const LENGTH_MAX: Duration = Duration::from_days(366 * 3);

/// Giảm thế nào.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BenefitInput {
    pub kind: String,
    /// `10`, `7.5`.
    pub percent: Option<String>,
    pub amount_minor: Option<i64>,
    pub cap_minor: Option<i64>,
    pub buy_quantity: Option<i64>,
    pub get_quantity: Option<i64>,
    pub max_sets: Option<i64>,
    pub count_by: Option<String>,
    pub tiers: Vec<TierText>,
}

/// Một bậc như người ta gõ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TierText {
    pub from_quantity: i64,
    pub percent: Option<String>,
    pub price_minor: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProgramInput {
    pub name: String,
    pub title: String,
    pub title_en: Option<String>,
    pub terms: Option<String>,
    pub terms_en: Option<String>,
    pub benefit: BenefitInput,
    pub include: Vec<Target>,
    pub exclude: Vec<Target>,
    pub gifts: Vec<Target>,
    pub group_ids: Vec<Uuid>,
    pub first_order: bool,
    pub min_amount_minor: i64,
    pub min_quantity: i64,
    pub with_price_lists: bool,
    pub trigger: String,
    pub listed: bool,
    pub priority: i32,
    pub exclusive: bool,
    pub exclusion_group: Option<String>,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub max_uses: Option<i64>,
    pub max_uses_per_buyer: Option<i64>,
    pub budget_minor: Option<i64>,
}

/// Phần giảm đã kiểm, đúng các cột của bảng.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Checked {
    pub percent: Option<i32>,
    pub tiers: Vec<TierInput>,
}

/// Kiểm và chuẩn hoá. Trường nào không thuộc loại đang chọn mà vẫn gửi thì báo, không lặng lẽ bỏ.
pub(crate) fn check(input: ProgramInput) -> Result<(ProgramInput, Checked), Error> {
    let mut problems = Vec::new();
    let found = &mut problems;
    let name = text::line("name", &input.name, 1, NAME_MAX, found);
    let title = text::line("title", &input.title, 1, NAME_MAX, found);
    let title_en = text::optional("title_en", input.title_en.as_deref(), NAME_MAX, found);
    let terms = text::note("terms", input.terms.as_deref(), TERMS_MAX, found);
    let terms_en = text::note("terms_en", input.terms_en.as_deref(), TERMS_MAX, found);
    let checked = check_benefit(&input.benefit, found);
    let include = check_targets("include", input.include, found);
    let exclude = check_targets("exclude", input.exclude, found);
    let gifts = check_targets("gifts", input.gifts, found);
    if !gifts.is_empty() && input.benefit.kind != kind::BUY_GET {
        found.push(unused("gifts"));
    } else if !gifts.is_empty()
        && !include.is_empty()
        && include.iter().all(|one| gifts.contains(one))
    {
        // Hàng tặng không tính là hàng phải mua, nên chương trình như vậy không bao giờ chạy.
        found.push(FieldError::new(
            "gifts",
            "same_goods",
            "are the goods to buy: leave this out to give one of the same goods",
        ));
    }
    let group_ids: BTreeSet<Uuid> = input.group_ids.into_iter().collect();
    if group_ids.len() > GROUPS_MAX {
        let problem = FieldError::new("group_ids", "length", "must have at most {max} ids");
        found.push(problem.with_param("max", GROUPS_MAX));
    }
    text::range("min_amount_minor", input.min_amount_minor, 0, AMOUNT_MAX, found);
    text::range("min_quantity", input.min_quantity, 0, QUANTITY_MAX, found);
    text::choice("trigger", &input.trigger, trigger::ALL, found);
    text::range("priority", input.priority.into(), 0, PRIORITY_MAX, found);
    let group = input.exclusion_group.as_deref().filter(|raw| !raw.trim().is_empty());
    let exclusion_group = group.map(|raw| text::key("exclusion_group", raw, found));
    if exclusion_group.as_ref().is_some_and(|group| group.len() > 64) {
        found.push(FieldError::new("exclusion_group", "length", "must be at most 64 characters"));
    }
    if matches!(input.benefit.kind.as_str(), kind::SHIPPING_PERCENT | kind::SHIPPING_AMOUNT) {
        // Mỗi đơn vốn chỉ một khoản trên phí giao, và nó luôn đi cùng các khoản trên tiền hàng: nhận hai trường này là hứa điều phép tính không làm.
        if input.exclusive {
            found.push(unused("exclusive"));
        }
        if exclusion_group.is_some() {
            found.push(unused("exclusion_group"));
        }
    }
    if input.ends_at <= input.starts_at {
        found.push(FieldError::new("ends_at", "range", "must be after `starts_at`"));
    } else if input.ends_at > input.starts_at + LENGTH_MAX {
        found.push(FieldError::new("ends_at", "range", "must be within 3 years of `starts_at`"));
    }
    let limits = [
        ("max_uses", input.max_uses, USES_MAX),
        ("max_uses_per_buyer", input.max_uses_per_buyer, USES_MAX),
        ("budget_minor", input.budget_minor, AMOUNT_MAX),
    ];
    for (field, value, max) in limits {
        if let Some(value) = value {
            text::range(field, value, 1, max, found);
        }
    }
    text::finish(problems)?;
    let input = ProgramInput {
        name,
        title,
        title_en,
        terms,
        terms_en,
        include,
        exclude,
        gifts,
        group_ids: group_ids.into_iter().collect(),
        exclusion_group,
        ..input
    };
    Ok((input, checked))
}

fn unused(field: &str) -> FieldError {
    FieldError::new(field, "not_used", "does not belong to this kind of promotion: leave it out")
}

fn missing(field: &str) -> FieldError {
    FieldError::new(field, "required", "is required for this kind of promotion")
}

/// ID không trùng, xếp theo thứ tự cố định: cùng nội dung thì cùng chữ lưu lại.
fn check_targets(field: &str, targets: Vec<Target>, problems: &mut Vec<FieldError>) -> Vec<Target> {
    if targets.len() > TARGETS_MAX {
        let problem = FieldError::new(field, "length", "must have at most {max} entries");
        problems.push(problem.with_param("max", TARGETS_MAX));
        return Vec::new();
    }
    for (at, target) in targets.iter().enumerate() {
        text::choice(&format!("{field}.{at}.kind"), &target.kind, TARGET_KINDS, problems);
    }
    targets.into_iter().collect::<BTreeSet<Target>>().into_iter().collect()
}

fn check_benefit(input: &BenefitInput, problems: &mut Vec<FieldError>) -> Checked {
    let of = input.kind.as_str();
    if !kind::ALL.contains(&of) {
        text::choice("benefit.kind", of, kind::ALL, problems);
        return Checked::default();
    }
    let needs_percent = [kind::PERCENT, kind::SHIPPING_PERCENT].contains(&of);
    let mut percent = match &input.percent {
        Some(raw) if needs_percent || of == kind::BUY_GET => {
            text::percent("benefit.percent", raw, problems)
        }
        Some(_) => {
            problems.push(unused("benefit.percent"));
            None
        }
        None if needs_percent => {
            problems.push(missing("benefit.percent"));
            None
        }
        None => None,
    };
    // Không nói gì là tặng hẳn.
    if of == kind::BUY_GET && input.percent.is_none() {
        percent = Some(WHOLE);
    }
    let amounts = [kind::AMOUNT, kind::AMOUNT_EACH, kind::SHIPPING_AMOUNT].contains(&of);
    let sets = of == kind::BUY_GET;
    let numbers = [
        ("benefit.amount_minor", input.amount_minor, amounts, amounts, AMOUNT_MAX),
        // Trần cho giảm một số tiền cố định là chính số đó.
        (
            "benefit.max_discount_minor",
            input.cap_minor,
            ![kind::AMOUNT, kind::SHIPPING_AMOUNT].contains(&of),
            false,
            AMOUNT_MAX,
        ),
        ("benefit.buy_quantity", input.buy_quantity, sets, sets, QUANTITY_MAX),
        ("benefit.get_quantity", input.get_quantity, sets, sets, QUANTITY_MAX),
        ("benefit.max_sets", input.max_sets, sets, false, QUANTITY_MAX),
    ];
    for (field, value, used, needed, max) in numbers {
        match value {
            Some(value) if used => text::range(field, value, 1, max, problems),
            Some(_) => problems.push(unused(field)),
            None if needed => problems.push(missing(field)),
            None => {}
        }
    }
    let tiers = of == kind::TIERS;
    match &input.count_by {
        Some(raw) if tiers => {
            text::choice("benefit.count_by", raw, count_by::ALL, problems);
        }
        Some(_) => problems.push(unused("benefit.count_by")),
        None => {}
    }
    if !tiers && !input.tiers.is_empty() {
        problems.push(unused("benefit.tiers"));
    }
    let tiers = if tiers { check_tiers(&input.tiers, problems) } else { Vec::new() };
    Checked { percent, tiers }
}

fn check_tiers(tiers: &[TierText], problems: &mut Vec<FieldError>) -> Vec<TierInput> {
    if tiers.is_empty() || tiers.len() > TIERS_MAX {
        let problem = FieldError::new("benefit.tiers", "length", "must have 1 to {max} steps");
        problems.push(problem.with_param("max", TIERS_MAX));
        return Vec::new();
    }
    let mut checked: Vec<TierInput> = Vec::new();
    for (at, tier) in tiers.iter().enumerate() {
        let field = |name: &str| format!("benefit.tiers.{at}.{name}");
        text::range(&field("from_quantity"), tier.from_quantity, 1, QUANTITY_MAX, problems);
        if checked.last().is_some_and(|before| before.from >= tier.from_quantity) {
            problems.push(FieldError::new(
                field("from_quantity"),
                "order",
                "must be more than in the step before",
            ));
        }
        let percent =
            tier.percent.as_ref().and_then(|raw| text::percent(&field("percent"), raw, problems));
        if tier.percent.is_some() == tier.price_minor.is_some() {
            problems.push(FieldError::new(
                format!("benefit.tiers.{at}"),
                "one_of",
                "must have exactly one of `percent` and `price_minor`",
            ));
        }
        if let Some(price) = tier.price_minor {
            text::range(&field("price_minor"), price, 0, AMOUNT_MAX, problems);
        }
        checked.push(TierInput {
            from: tier.from_quantity,
            percent,
            price_minor: tier.price_minor,
        });
    }
    checked
}

/// Phần giảm của một chương trình đã lưu.
pub(crate) fn benefit_of(program: &Program) -> Result<Benefit, Error> {
    let broken = || Error::internal("a stored promotion lacks a number its kind needs");
    let percent = || program.percent.ok_or_else(broken);
    let amount = || program.amount_minor.ok_or_else(broken);
    Ok(match program.kind.as_str() {
        kind::PERCENT => Benefit::Percent(percent()?),
        kind::AMOUNT => Benefit::Amount(amount()?),
        kind::AMOUNT_EACH => Benefit::AmountEach(amount()?),
        kind::SHIPPING_PERCENT => Benefit::ShippingPercent(percent()?),
        kind::SHIPPING_AMOUNT => Benefit::ShippingAmount(amount()?),
        kind::BUY_GET => Benefit::BuyGet {
            buy: program.buy_quantity.ok_or_else(broken)?,
            get: program.get_quantity.ok_or_else(broken)?,
            percent: percent()?,
            max_sets: program.max_sets,
        },
        kind::TIERS => Benefit::Tiers {
            by: match program.count_by.as_deref() {
                Some(count_by::PRODUCT) => CountBy::Product,
                Some(count_by::ALL_GOODS) => CountBy::All,
                _ => CountBy::Variant,
            },
            steps: from_json::<Vec<TierInput>>(&program.tiers)?
                .into_iter()
                .map(|step| {
                    let price = match (step.percent, step.price_minor) {
                        (Some(share), _) => TierPrice::Percent(share),
                        (None, Some(price)) => TierPrice::Each(price),
                        (None, None) => return Err(broken()),
                    };
                    Ok(Tier { from: step.from, price })
                })
                .collect::<Result<_, Error>>()?,
        },
        _ => return Err(Error::internal("a stored promotion has an unknown kind")),
    })
}
