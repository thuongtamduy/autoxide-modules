//! Event khi quy tắc bán hàng đổi. Ghi cùng transaction; ai làm nằm ở nhật ký của core.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Date;
use serde::Serialize;
use uuid::Uuid;

/// The groups of the law pack a category is in, as events tell them.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CategoryGroupsSnapshot {
    /// The unit whose products (and those of the units below) follow them.
    pub org_id: Uuid,
    pub category_id: Uuid,
    /// Codes of the groups.
    pub groups: Vec<String>,
}

/// Payload of `catalog.category_groups_changed`: the groups `before` and `after`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CategoryGroupsChanged(pub Change<CategoryGroupsSnapshot>);

impl Event for CategoryGroupsChanged {
    const NAME: &'static str = "catalog.category_groups_changed";
}

/// A rule of the shop, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RuleSnapshot {
    /// The unit whose products (and those of the units below) follow it.
    pub org_id: Uuid,
    /// `null`: every product.
    pub category_id: Option<Uuid>,
    /// `attribute`, `statement`, `document`, `min_age`, `age_declaration`, `no_cash`, `max_per_order` or `ban`.
    pub kind: String,
    pub reason: String,
    pub effective_from: Date,
    pub effective_to: Option<Date>,
}

/// Payload of `catalog.rule_created`: `after` is the new rule.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RuleCreated(pub Change<RuleSnapshot>);

impl Event for RuleCreated {
    const NAME: &'static str = "catalog.rule_created";
}

/// Payload of `catalog.rule_deleted`: `before` is the deleted rule.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RuleDeleted(pub Change<RuleSnapshot>);

impl Event for RuleDeleted {
    const NAME: &'static str = "catalog.rule_deleted";
}

pub(crate) fn all() -> [EventInfo; 3] {
    [
        EventInfo::of::<CategoryGroupsChanged>(
            "A category was put in or taken out of groups of goods of the law pack.",
        )
        .about_unit(),
        EventInfo::of::<RuleCreated>("The shop added a rule of its own for products.").about_unit(),
        EventInfo::of::<RuleDeleted>("A rule of the shop was deleted.").about_unit(),
    ]
}
