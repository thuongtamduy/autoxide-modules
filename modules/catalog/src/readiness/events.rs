//! Event khi hàng đang bán không còn đạt quy tắc. Ghi cùng transaction với việc nó kể.

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Date;
use serde::Serialize;
use uuid::Uuid;

use super::entity::IssueProblem;

/// What a product lacks to stay on sale.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct SaleProblemSnapshot {
    /// What is missing: `attributes.<code>`, `documents.<kind>`, `category_ids.…` or `sale.<rule>`.
    pub what: String,
    /// `required`, `expired`, `unconfirmed`, `prohibited`, `label_group` or `subgroup`.
    pub code: String,
    /// Codes of the rules that ask for it.
    pub rules: Vec<String>,
    /// The product stops being sold on this day (Vietnam time) while it lacks this.
    pub stop_on: Date,
}

impl From<&IssueProblem> for SaleProblemSnapshot {
    fn from(problem: &IssueProblem) -> Self {
        SaleProblemSnapshot {
            what: problem.key.clone(),
            code: problem.code.clone(),
            rules: problem.rules.clone(),
            stop_on: problem.stop_on,
        }
    }
}

/// Payload of `catalog.product_sale_at_risk`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProductSaleAtRisk {
    /// Unit of the organization tree the product belongs to.
    pub org_id: Uuid,
    pub product_id: Uuid,
    /// The day it stops being sold unless `problems` are fixed.
    pub stop_on: Date,
    pub problems: Vec<SaleProblemSnapshot>,
}

impl Event for ProductSaleAtRisk {
    const NAME: &'static str = "catalog.product_sale_at_risk";
}

/// Payload of `catalog.product_stopped_by_rules`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProductStoppedByRules {
    /// Unit of the organization tree the product belongs to.
    pub org_id: Uuid,
    pub product_id: Uuid,
    pub stopped_on: Date,
    pub problems: Vec<SaleProblemSnapshot>,
}

impl Event for ProductStoppedByRules {
    const NAME: &'static str = "catalog.product_stopped_by_rules";
}

pub(crate) fn all() -> [EventInfo; 2] {
    [
        EventInfo::of::<ProductSaleAtRisk>(
            "A product on sale lacks something a rule asks for, or soon will; it stops being sold on `stop_on`.",
        )
        .about_unit(),
        EventInfo::of::<ProductStoppedByRules>(
            "A product was taken off sale because it no longer met the rules.",
        )
        .about_unit(),
    ]
}
