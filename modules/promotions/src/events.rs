//! Event module phát, ghi CÙNG transaction với thay đổi nó kể. Không bao giờ mang MÃ giảm giá: event đi vào nhật ký và webhook, mà mã chưa dùng là tiền. Không có gì về một người mua.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::{Date, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use crate::entity::{Batch, Code, Program};
use crate::text::percent_text;

/// A promotion, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct ProgramSnapshot {
    pub id: Uuid,
    /// The unit it is for, with the units below.
    pub org_id: Uuid,
    pub name: String,
    /// `draft`, `active`, `paused` or `ended`.
    pub status: String,
    /// What it gives: `percent`, `amount`, `amount_each`, `buy_get`, `tiers`, `shipping_percent` or `shipping_amount`.
    pub kind: String,
    pub percent: Option<String>,
    pub amount_minor: Option<i64>,
    pub currency: String,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub max_uses: Option<i64>,
    pub budget_minor: Option<i64>,
    /// Why it may go above the usual legal limit; `none`: it may not.
    pub exemption: String,
    pub exemption_reference: Option<String>,
    /// Whether `gift_at_cost` is compared with what the gift cost in stock.
    pub cost_compared: bool,
    pub notified_on: Option<Date>,
    /// Why it was stopped early: a code.
    pub stop_reason: Option<String>,
}

impl ProgramSnapshot {
    pub(crate) fn of(row: &Program) -> Self {
        ProgramSnapshot {
            id: row.id,
            org_id: row.org_id,
            name: row.name.clone(),
            status: row.status.clone(),
            kind: row.kind.clone(),
            percent: row.percent.map(percent_text),
            amount_minor: row.amount_minor,
            currency: row.currency.clone(),
            starts_at: row.starts_at,
            ends_at: row.ends_at,
            max_uses: row.max_uses,
            budget_minor: row.budget_minor,
            exemption: row.exemption.clone(),
            exemption_reference: row.exemption_reference.clone(),
            cost_compared: row.cost_compared,
            notified_on: row.notified_on,
            stop_reason: row.stop_reason.clone(),
        }
    }
}

macro_rules! program_event {
    ($(#[$doc:meta])* $name:ident, $event:literal) => {
        $(#[$doc])*
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $name(pub Change<ProgramSnapshot>);

        impl Event for $name {
            const NAME: &'static str = $event;
        }
    };
}

program_event!(
    /// Payload of `promotions.program_created`.
    ProgramCreated,
    "promotions.program_created"
);
program_event!(
    /// Payload of `promotions.program_updated`: its content or what was declared about the law changed.
    ProgramUpdated,
    "promotions.program_updated"
);
program_event!(
    /// Payload of `promotions.program_activated`.
    ProgramActivated,
    "promotions.program_activated"
);
program_event!(
    /// Payload of `promotions.program_paused`.
    ProgramPaused,
    "promotions.program_paused"
);
program_event!(
    /// Payload of `promotions.program_ended`.
    ProgramEnded,
    "promotions.program_ended"
);
program_event!(
    /// Payload of `promotions.program_deleted`.
    ProgramDeleted,
    "promotions.program_deleted"
);

/// Payload of `promotions.unit_switched`: a unit turned a promotion on or off for itself and the units below.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UnitSwitched {
    pub program_id: Uuid,
    /// The unit that switched.
    pub org_id: Uuid,
    pub enabled: bool,
    pub reason: Option<String>,
}

impl Event for UnitSwitched {
    const NAME: &'static str = "promotions.unit_switched";
}

/// A discount code without the code itself, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct CodeSnapshot {
    pub id: Uuid,
    pub program_id: Uuid,
    pub max_uses: Option<i64>,
    pub max_uses_per_buyer: Option<i64>,
    pub expires_at: Option<Timestamp>,
    pub active: bool,
}

impl CodeSnapshot {
    pub(crate) fn of(row: &Code) -> Self {
        CodeSnapshot {
            id: row.id,
            program_id: row.program_id,
            max_uses: row.max_uses,
            max_uses_per_buyer: row.max_uses_per_buyer,
            expires_at: row.expires_at,
            active: row.active,
        }
    }
}

/// Payload of `promotions.code_changed`: `before` is missing when it was just added, `after` when it was removed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CodeChanged(pub Change<CodeSnapshot>);

impl Event for CodeChanged {
    const NAME: &'static str = "promotions.code_changed";
}

/// Payload of `promotions.codes_generated`: a batch of codes is complete.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CodesGenerated {
    pub batch_id: Uuid,
    pub program_id: Uuid,
    pub count: i64,
}

impl CodesGenerated {
    pub(crate) fn of(batch: &Batch) -> Self {
        CodesGenerated { batch_id: batch.id, program_id: batch.program_id, count: batch.made }
    }
}

impl Event for CodesGenerated {
    const NAME: &'static str = "promotions.codes_generated";
}

/// Payload of `promotions.program_used_up`: the last use or the last money of a promotion was taken.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProgramUsedUp {
    pub id: Uuid,
    pub org_id: Uuid,
    pub used_count: i64,
    pub used_minor: i64,
}

impl Event for ProgramUsedUp {
    const NAME: &'static str = "promotions.program_used_up";
}

/// Payload of `promotions.settings_changed`: what the unit now sets; `null`: as the unit above.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SettingsChanged {
    pub org_id: Uuid,
    pub max_percent: Option<String>,
    pub max_codes: Option<i32>,
    /// Entries of goods nobody may promote: how many the unit declared with this change, and how many it took back.
    pub restricted_added: i64,
    pub restricted_removed: i64,
}

impl Event for SettingsChanged {
    const NAME: &'static str = "promotions.settings_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<ProgramCreated>("A promotion was drafted.").about_unit(),
        EventInfo::of::<ProgramUpdated>("A promotion was changed.").about_unit(),
        EventInfo::of::<ProgramActivated>("A promotion was turned on; it applies from its start.")
            .about_unit(),
        EventInfo::of::<ProgramPaused>("A promotion was paused.").about_unit(),
        EventInfo::of::<ProgramEnded>("A promotion was closed for good.").about_unit(),
        EventInfo::of::<ProgramDeleted>("A promotion that never ran was deleted.").about_unit(),
        EventInfo::of::<UnitSwitched>("A unit turned a promotion on or off for itself.")
            .about_unit(),
        EventInfo::of::<CodeChanged>("A discount code was added or changed."),
        EventInfo::of::<CodesGenerated>("A batch of discount codes is complete."),
        EventInfo::of::<ProgramUsedUp>("A promotion has no uses or no money left.").about_unit(),
        EventInfo::of::<SettingsChanged>("How a unit combines promotions was changed.")
            .about_unit(),
    ]
}

pub(crate) fn program_subject(id: Uuid) -> Option<String> {
    Some(format!("promotions.program:{id}"))
}
