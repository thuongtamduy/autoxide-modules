use std::collections::BTreeMap;
use std::sync::LazyLock;

use autoxide_kernel::time::{Date, TimeZone, Timestamp};
use serde::Deserialize;

use crate::{
    DiscountTiming, MoneyError, Policy, PriceBasis, Rounding, RoundingMode, TaxMethod, TaxTreatment,
};

/// The tax treatment of one category during some days.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct RateRule {
    /// Label a product carries, e.g. `vat.standard`.
    pub category: String,
    pub treatment: TaxTreatment,
    /// First day it applies.
    pub effective_from: Date,
    /// Last day it applies, included; none while no end is known.
    pub effective_to: Option<Date>,
    /// The law, article and clause.
    pub basis: String,
}

/// The calculation policy during some days.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PolicyRule {
    pub policy: Policy,
    pub effective_from: Date,
    pub effective_to: Option<Date>,
    /// For each choice: the law behind it, or that it is a convention.
    pub basis: BTreeMap<String, String>,
}

/// Tax rates and rounding as data with effective days. Fixed once read: a change is a new version of the data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleBook {
    reviewed: String,
    zone: TimeZone,
    rates: Vec<RateRule>,
    policies: Vec<PolicyRule>,
}

/// Dạng trong file JSON.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBook {
    reviewed: String,
    utc_offset_minutes: i32,
    rates: Vec<RateRule>,
    policies: Vec<RawPolicy>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPolicy {
    effective_from: Date,
    effective_to: Option<Date>,
    prices: PriceBasis,
    tax_method: TaxMethod,
    tax_rounding: RoundingMode,
    discount_timing: DiscountTiming,
    discount_rounding: RawRounding,
    cash_rounding: RawRounding,
    basis: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRounding {
    mode: RoundingMode,
    step: i64,
}

static VIETNAM: LazyLock<Result<RuleBook, MoneyError>> =
    LazyLock::new(|| RuleBook::from_json(include_str!("../rules/vn.json")));

impl RuleBook {
    /// The defaults for Vietnam (`rules/vn.json`). The legal basis of each is in `docs/DECISIONS.md`.
    pub fn vietnam() -> Result<&'static RuleBook, MoneyError> {
        VIETNAM.as_ref().map_err(Clone::clone)
    }

    /// Reads a rule book, refusing one in which two rules answer for the same day.
    pub fn from_json(json: &str) -> Result<RuleBook, MoneyError> {
        let raw: RawBook =
            serde_json::from_str(json).map_err(|error| invalid(error.to_string()))?;
        let zone = raw
            .utc_offset_minutes
            .checked_mul(60)
            .and_then(TimeZone::fixed)
            .ok_or_else(|| invalid("utc_offset_minutes"))?;
        let policies = raw
            .policies
            .into_iter()
            .map(|raw| {
                let rounding = |raw: RawRounding| Rounding::to_step(raw.mode, raw.step);
                Ok(PolicyRule {
                    policy: Policy {
                        prices: raw.prices,
                        tax_method: raw.tax_method,
                        tax_rounding: raw.tax_rounding,
                        discount_timing: raw.discount_timing,
                        discount_rounding: rounding(raw.discount_rounding)?,
                        cash_rounding: rounding(raw.cash_rounding)?,
                    },
                    effective_from: raw.effective_from,
                    effective_to: raw.effective_to,
                    basis: raw.basis,
                })
            })
            .collect::<Result<Vec<PolicyRule>, MoneyError>>()?;
        let book = RuleBook { reviewed: raw.reviewed, zone, rates: raw.rates, policies };
        book.check()?;
        Ok(book)
    }

    /// Who checked the data, and when.
    pub fn reviewed(&self) -> &str {
        &self.reviewed
    }

    pub fn rates(&self) -> &[RateRule] {
        &self.rates
    }

    pub fn policies(&self) -> &[PolicyRule] {
        &self.policies
    }

    /// The calendar day of a moment where these rules apply. A sale at 18:00 UTC on 31 December is already on
    /// 1 January in Vietnam, and taxed at the rate of that day.
    pub fn day_of(&self, at: Timestamp) -> Date {
        at.date_in(&self.zone)
    }

    /// The treatment of a category on a day; an error when the book does not know it, never a guess. The day is the one VAT
    /// arises on (delivery, or the invoice), not the day of the order.
    pub fn treatment_on(&self, category: &str, day: Date) -> Result<TaxTreatment, MoneyError> {
        self.rates
            .iter()
            .find(|rule| {
                rule.category == category && covers(rule.effective_from, rule.effective_to, day)
            })
            .map(|rule| rule.treatment)
            .ok_or_else(|| MoneyError::NoRule { name: category.to_owned(), day })
    }

    /// The calculation policy on a day.
    pub fn policy_on(&self, day: Date) -> Result<Policy, MoneyError> {
        self.policies
            .iter()
            .find(|rule| covers(rule.effective_from, rule.effective_to, day))
            .map(|rule| rule.policy)
            .ok_or_else(|| MoneyError::NoRule { name: "policy".to_owned(), day })
    }

    fn check(&self) -> Result<(), MoneyError> {
        let mut spans: Vec<(&str, Date, Option<Date>)> = self
            .rates
            .iter()
            .map(|rule| (rule.category.as_str(), rule.effective_from, rule.effective_to))
            .chain(self.policies.iter().map(|rule| {
                // Chuỗi rỗng không phải nhãn hợp lệ (kiểm dưới đây), nên không lẫn với nhóm thuế.
                ("", rule.effective_from, rule.effective_to)
            }))
            .collect();
        if self.rates.iter().any(|rule| rule.category.is_empty()) {
            return Err(invalid("a rate has no category"));
        }
        spans.sort_unstable();
        for (name, from, to) in &spans {
            if to.is_some_and(|to| to < *from) {
                return Err(invalid(format!("`{name}` from {from} ends before it starts")));
            }
        }
        for pair in spans.windows(2) {
            let ((name, _, to), (next, from, _)) = (pair[0], pair[1]);
            if name == next && to.is_none_or(|to| from <= to) {
                return Err(invalid(format!("`{name}` has two rules on {from}")));
            }
        }
        Ok(())
    }
}

fn covers(from: Date, to: Option<Date>, day: Date) -> bool {
    from <= day && to.is_none_or(|to| day <= to)
}

fn invalid(reason: impl Into<String>) -> MoneyError {
    MoneyError::InvalidRules { reason: reason.into() }
}
