//! Số liệu tổng quan (`GET /kernel/figures`): việc đang chờ người biên tập, trong các đơn vị người gọi đọc được.

use std::sync::Arc;

use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::CallerScope;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::ai_label::EntryAi;
use crate::permissions::CONTENT_READ;
use crate::schedules::{FAILED, Schedule};

/// Lịch hỏng không bao giờ đổi trạng thái (nó là lịch sử), nên chỉ đếm lịch mới hỏng: không thì con số chỉ tăng.
const RECENT: Duration = Duration::from_days(7);

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    context.contribute::<dyn FigureSource>(Arc::new(ReviewsWaiting))?;
    context.contribute::<dyn FigureSource>(Arc::new(SchedulesFailed))
}

/// Đúng số dòng của `GET /content/reviews`.
struct ReviewsWaiting;

#[autoxide_kernel::async_trait]
impl FigureSource for ReviewsWaiting {
    fn figure(&self) -> Figure {
        Figure::count(
            "content.reviews_waiting",
            "Posts and pages waiting for a review",
            CONTENT_READ.permission(),
        )
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        const NO_OWNER: Option<Col<EntryAi, Uuid>> = None;
        // Index `(tenant_id, org_id, review_pending, entry_id)`, cả khách thì `(tenant_id, review_pending, entry_id)`.
        let read = scope.tenant().db().read();
        let waiting = read
            .find::<EntryAi>()
            .filter(scope.filter(EntryAi::ORG_ID, NO_OWNER)?)
            .filter(EntryAi::REVIEW_PENDING.eq(true));
        Ok(FigureValue::Count(waiting.count().await?))
    }
}

/// Lịch đăng / gỡ hỏng trong [`RECENT`].
struct SchedulesFailed;

#[autoxide_kernel::async_trait]
impl FigureSource for SchedulesFailed {
    fn figure(&self) -> Figure {
        Figure::count(
            "content.schedules_failed",
            "Schedules that failed in the last 7 days",
            CONTENT_READ.permission(),
        )
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        const NO_OWNER: Option<Col<Schedule, Uuid>> = None;
        // Index `content_schedule_finished_idx`.
        let read = scope.tenant().db().read();
        let failed = read
            .find::<Schedule>()
            .filter(scope.filter(Schedule::ORG_ID, NO_OWNER)?)
            .filter(Schedule::STATUS.eq(FAILED.to_owned()))
            .filter(Schedule::FINISHED_AT.gte(Some(Timestamp::now() - RECENT)));
        Ok(FigureValue::Count(failed.count().await?))
    }
}
