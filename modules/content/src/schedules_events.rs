//! Event của lịch đăng / gỡ (`schedules.rs`): tạo, huỷ, hỏng. Lịch chạy xong thì event là của chính việc đăng / gỡ.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::schedules::Schedule;

pub(crate) const SCHEDULE_CREATED: EventInfo = EventInfo::of::<ScheduleCreated>(
    "A post or page was scheduled to be published or taken down at a set time.",
)
.about_unit();
pub(crate) const SCHEDULE_CANCELED: EventInfo = EventInfo::of::<ScheduleCanceled>(
    "A waiting schedule was canceled, by hand or because the entry was published, taken down or archived by hand.",
).about_unit();
pub(crate) const SCHEDULE_FAILED: EventInfo = EventInfo::of::<ScheduleFailed>(
    "A schedule could not run at its time, or will not run because the account that made it was deleted; \
     `after.error_code` says why.",
)
.about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![SCHEDULE_CREATED, SCHEDULE_CANCELED, SCHEDULE_FAILED]
}

/// A schedule, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScheduleSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub id: Uuid,
    pub entry_id: Uuid,
    /// `publish` or `unpublish`.
    pub action: String,
    pub run_at: Timestamp,
    /// `pending`, `done`, `failed` or `canceled`.
    pub status: String,
    /// Why it failed, or why the server canceled it.
    pub error_code: Option<String>,
}

/// Payload of `content.schedule_created`: `after` is the new schedule.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScheduleCreated(pub Change<ScheduleSnapshot>);

impl Event for ScheduleCreated {
    const NAME: &'static str = "content.schedule_created";
}

/// Payload of `content.schedule_canceled`: the schedule `before` and `after` it was canceled.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScheduleCanceled(pub Change<ScheduleSnapshot>);

impl Event for ScheduleCanceled {
    const NAME: &'static str = "content.schedule_canceled";
}

/// Payload of `content.schedule_failed`: the schedule `before` and `after` it failed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScheduleFailed(pub Change<ScheduleSnapshot>);

impl Event for ScheduleFailed {
    const NAME: &'static str = "content.schedule_failed";
}

pub(crate) fn snapshot(row: &Schedule) -> ScheduleSnapshot {
    ScheduleSnapshot {
        org_id: row.org_id,
        id: row.id,
        entry_id: row.entry_id,
        action: row.action.clone(),
        run_at: row.run_at,
        status: row.status.clone(),
        error_code: row.error_code.clone(),
    }
}
