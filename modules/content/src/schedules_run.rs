//! Chạy lịch đăng / gỡ đến giờ (job `content.run_schedule`; luật chung ở đầu `schedules.rs`).
//!
//! Mỗi lịch chạy hai bước:
//! 1. NGOÀI transaction ([`EntryService::prepare`]): kiểm lại người hẹn còn được làm việc này không
//!    (`PrincipalSnapshot::recheck`: tài khoản còn hoạt động, API key / OAuth chưa bị thu hồi, còn quyền đăng), và
//!    hỏi `files` về ảnh của bản nháp. Cả hai gọi module khác nên không làm trong lúc giữ khoá.
//! 2. TRONG transaction ghi: khoá mục và lịch, kiểm lịch vẫn là lịch đã chuẩn bị, chạy như lệnh tay, đánh dấu xong.
//!
//! Mỗi lịch có HAI job cùng loại (`create_schedule`): job đúng giờ, và job dự phòng [`SECOND_RUN_AFTER`] sau. Job hết lượt
//! thử thì core gọi `gave_up` để đánh lịch hỏng, nhưng chỉ gọi một lần, và không gọi nếu tiến trình chết đúng lúc đó hay
//! database hỏng: lịch khi ấy nằm `pending` mãi, chặn cả lịch mới. Job dự phòng thấy lịch đã xong thì không làm gì (trường
//! hợp thường), còn `pending` thì chạy như job đầu. Hai job chạy chồng nhau vô hại: chúng khoá cùng dòng mục và lịch.
//!
//! Quyền kiểm theo `Rights::Standing` (quyền thường trực): người hẹn đăng xuất, hay lịch chạy ngoài khung giờ làm việc
//! của họ, thì bài vẫn lên đúng giờ — hẹn giờ là để không phải ngồi đó. Quyền của họ bị rút, tài khoản bị khoá, key bị
//! thu hồi thì lịch thành `failed` với mã của core (`permission_revoked`, `actor_revoked`, `credential_revoked`).

use std::sync::Arc;

use autoxide_kernel::access::{PERMISSION_REVOKED, Principal, PrincipalSnapshot, Rights};
use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::job::{Job, JobContext, JobHandler, JobRegistration};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Entry, EntryListing};
use crate::images::CheckedImages;
use crate::publish_own;
use crate::schedules::{
    DONE, FAILED, PENDING, Schedule, ScheduleAction, finish, lock_entry, owner_deleted,
};
use crate::schedules_events::{ScheduleFailed, snapshot};
use crate::scope;
use crate::service::{EntryService, not_found};
use crate::tree;

/// Số vòng tối đa một lần chạy job xử lý (mỗi mục chỉ có tối đa hai lịch chờ; đây là chặn trên an toàn).
const MAX_PER_RUN: usize = 10;

/// Job dự phòng chạy sau giờ hẹn bấy lâu. Đủ lâu để job đầu chắc chắn đã thôi (5 lượt, mỗi lượt vài phút là cùng), đủ sớm
/// để bài lỡ còn lên trong ngày.
pub(crate) const SECOND_RUN_AFTER: Duration = Duration::from_hours(1);

/// Lịch đăng trễ tối đa bấy nhiêu mà vẫn đăng (máy chủ dừng, gói của khách đang chỉ đọc…); trễ hơn thì `failed` với
/// `content.schedule_missed`: một bài bỗng lên website nhiều ngày sau giờ hẹn là điều không ai còn chờ. Một ngày: bài lỡ vì
/// sự cố ban đêm hay cuối ngày vẫn lên khi máy chủ chạy lại.
pub(crate) const MAX_LATE: Duration = Duration::from_hours(24);

/// Thứ một lịch cần, lấy trước transaction của nó.
struct Prepared {
    /// Người hẹn, với quyền họ CÒN giữ lúc này.
    principal: Principal,
    images: CheckedImages,
}

// `impl EntryService` ở file riêng (như `schedules.rs`): service vẫn là một.
impl EntryService {
    /// Job của lịch `schedule_id` tới giờ: chạy mọi lịch đến hạn của mục đó theo giờ hẹn (lịch đăng và gỡ cùng trễ
    /// thì vẫn đúng thứ tự, dù job nào được lấy trước). Chạy lại vô hại: lịch đã chạy / huỷ / mục đã xoá thì bỏ qua.
    /// Lỗi nghiệp vụ ghi vào lịch và trả `Ok`; lỗi hạ tầng trả `Err` để job thử lại.
    pub(crate) async fn run_schedule(
        &self,
        tenant: &TenantContext,
        schedule_id: Uuid,
    ) -> Result<(), Error> {
        let own = tenant
            .db()
            .read_latest()
            .find::<Schedule>()
            .filter(Schedule::ID.eq(schedule_id))
            .one()
            .await?;
        // Mục đã xoá (lịch xoá theo) hay lịch đã xong: không còn gì làm. Kiểm thật nằm trong transaction ở dưới.
        let Some(own) = own.filter(|own| own.status == PENDING) else { return Ok(()) };
        // Lịch của chính job luôn đến hạn khi job chạy, kể cả khi đồng hồ máy này chậm hơn máy xếp job.
        let deadline = own.run_at.max(Timestamp::now());
        for _ in 0..MAX_PER_RUN {
            if !self.run_next_due(tenant, own.entry_id, deadline).await? {
                return Ok(());
            }
        }
        // Lịch của mục đổi liên tục trong lúc chạy: để job thử lại, không bỏ lịch nằm chờ mãi.
        Err(Error::internal(format!("content schedule {schedule_id}: schedules kept changing")))
    }

    /// Chạy lịch chờ sớm nhất của mục `entry_id` có giờ hẹn không sau `deadline`. `false`: không còn lịch nào.
    async fn run_next_due(
        &self,
        tenant: &TenantContext,
        entry_id: Uuid,
        deadline: Timestamp,
    ) -> Result<bool, Error> {
        // Sớm nhất trước; cùng giờ thì theo thứ tự tạo. Câu trong transaction ở dưới sắp y như vậy.
        let due = tenant
            .db()
            .read_latest()
            .find::<Schedule>()
            .filter(is_due(entry_id, deadline))
            .order_asc(Schedule::RUN_AT)
            .order_asc(Schedule::ID)
            .one()
            .await?;
        let Some(due) = due else { return Ok(false) };
        if is_missed(&due, Timestamp::now()) && !after_late_unpublish(tenant, &due).await? {
            self.fail(tenant, due.id, missed().code()).await?;
            return Ok(true);
        }
        let prepared = match self.prepare(tenant, &due).await {
            Ok(prepared) => prepared,
            Err(error) if is_rejection(&error) => {
                self.fail(tenant, due.id, error.code()).await?;
                return Ok(true);
            }
            Err(error) => return Err(error),
        };
        let ran = self.run_prepared(tenant, &due, &prepared, deadline).await;
        let (by, images) = (&prepared.principal, &prepared.images);
        let action = ScheduleAction::parse(&due.action)?.to_action();
        self.after_change(tenant, by, entry_id, action, images).await;
        ran
    }

    /// Transaction của lịch `due` đã chuẩn bị. `true`: còn có thể có lịch khác tới hạn.
    async fn run_prepared(
        &self,
        tenant: &TenantContext,
        due: &Schedule,
        prepared: &Prepared,
        deadline: Timestamp,
    ) -> Result<bool, Error> {
        let entry_id = due.entry_id;
        let transaction = tenant.db().begin_write().await?;
        // Thứ tự khoá như đăng tay: cây (nếu là trang) → dòng mục → dòng lịch. Mọi thứ dẫn tới quyết định đăng đọc
        // trong transaction ghi này.
        tree::lock_if_page(&transaction, tenant, entry_id).await?;
        let Some(entry) = lock_entry(&transaction, entry_id).await? else { return Ok(false) };
        let next = transaction
            .find::<Schedule>()
            .filter(is_due(entry_id, deadline))
            .order_asc(Schedule::RUN_AT)
            .order_asc(Schedule::ID)
            .for_update()
            .one()
            .await?;
        let Some(next) = next else { return Ok(false) };
        if next.id != due.id {
            // Lịch vừa chuẩn bị đã được chạy / huỷ ở nơi khác: vòng sau chuẩn bị lại cho lịch này.
            transaction.rollback().await?;
            return Ok(true);
        }
        match self.run_one(&transaction, tenant, &next, prepared).await {
            Ok(after) => {
                finish(&transaction, &next, DONE, None).await?;
                if next.action == ScheduleAction::Unpublish.as_str() {
                    repin(&transaction, entry_id, entry.updated_at, after.updated_at).await?;
                }
                transaction.commit().await?;
                tracing::info!(entry_id = %entry_id, schedule_id = %next.id, action = %next.action, "content schedule ran");
                if next.action == ScheduleAction::Publish.as_str() {
                    // Như đăng tay: người hẹn có thể xem được ảnh mà người viết không gắn được.
                    let by = &prepared.principal;
                    self.held().hold_body(tenant, by, entry_id, &after.body, None).await;
                }
                Ok(true)
            }
            Err(error) if is_rejection(&error) => {
                // Trang cha / con hẹn cùng giờ: job của chúng không theo thứ tự nào. Mục liên quan còn lịch đến hạn thì
                // đây chưa phải lỗi thật: để job thử lại sau (core lùi giờ thử), đợi lịch kia chạy. Hỏi TRƯỚC khi bỏ
                // transaction: còn giữ khoá cây thì job kia chưa thể vừa chạy xong giữa lúc lỗi và lúc hỏi (hỏi sau thì
                // thấy lịch kia đã `done` và đánh hỏng oan lịch này). Hai mã này là lỗi luật, không phải lệnh SQL hỏng,
                // nên transaction còn đọc được trên PostgreSQL.
                let related = related_due(&transaction, entry_id, error.code(), deadline).await?;
                // Lệnh SQL hỏng (vd unique) làm hỏng cả transaction trên PostgreSQL: bỏ nó, ghi lỗi trong transaction mới.
                transaction.rollback().await?;
                if related {
                    return Err(Error::internal(format!(
                        "content schedule {}: a schedule of its parent or subpage is due first; retrying later",
                        next.id
                    )));
                }
                self.fail(tenant, next.id, &stored_code(&error, entry_id)).await?;
                Ok(true)
            }
            Err(error) => Err(error),
        }
    }

    /// Bước ngoài transaction của lịch `schedule`: người hẹn với quyền còn giữ lúc này, và ảnh của bản nháp.
    async fn prepare(
        &self,
        tenant: &TenantContext,
        schedule: &Schedule,
    ) -> Result<Prepared, Error> {
        let requested_by = schedule.requested_by.as_ref().ok_or_else(owner_deleted)?;
        let snapshot = asked_here(tenant, requested_by)?;
        // Không có bộ kiểm lại (service dựng thiếu): đóng, không tin bản chụp quyền.
        let recheck = self.recheck().ok_or_else(|| {
            Error::internal("content schedules cannot run: the service has no permission recheck")
        })?;
        // Còn `content.publish` hay `content.publish_own` ở đâu đó (`needs` của core là "đủ cả", nên hỏi riêng); đúng nút của
        // mục, và mục có phải của người hẹn không, thì `change_status_in` kiểm trong transaction.
        let principal = snapshot.recheck(tenant, recheck, Rights::Standing, &[]).await?;
        if !publish_own::EITHER.iter().any(|permission| principal.has(permission.as_ref())) {
            return Err(revoked());
        }
        let action = ScheduleAction::parse(&schedule.action)?.to_action();
        let images = self.images_to_change(tenant, &principal, schedule.entry_id, action).await?;
        Ok(Prepared { principal, images })
    }

    /// Chạy một lịch trong `transaction` (đã khoá mục và lịch), như người hẹn làm tay.
    async fn run_one(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        schedule: &Schedule,
        prepared: &Prepared,
    ) -> Result<Entry, Error> {
        // Quyền đăng ở nút của mục: `change_status_in` kiểm (như lệnh tay).
        let action = ScheduleAction::parse(&schedule.action)?;
        let expected = match action {
            ScheduleAction::Publish => Some(schedule.entry_version.ok_or_else(|| {
                Error::internal(format!("content schedule {} has no entry version", schedule.id))
            })?),
            ScheduleAction::Unpublish => None,
        };
        self.change_status_in(
            transaction,
            tenant,
            &prepared.principal,
            schedule.entry_id,
            action.to_action(),
            expected,
            &prepared.images,
        )
        .await
    }

    /// Lịch `id` thành `failed` với mã `code` (nếu còn chờ), kèm event `content.schedule_failed`.
    pub(crate) async fn fail(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        code: &str,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Chỉ khoá dòng lịch này; sau nó chỉ còn khoá của job báo lịch hỏng, thứ không ai giữ mà chờ lịch: không kẹt với thứ tự mục → lịch.
        let before =
            transaction.find::<Schedule>().filter(Schedule::ID.eq(id)).for_update().one().await?;
        let Some(before) = before.filter(|before| before.status == PENDING) else {
            return Ok(());
        };
        let after = finish(&transaction, &before, FAILED, Some(code)).await?;
        self.outbox()
            .record(
                &transaction,
                tenant,
                Actor::system(),
                crate::events::subject(before.entry_id),
                &ScheduleFailed(Change::updated(snapshot(&before), snapshot(&after))),
            )
            .await?;
        // Người chỉ đăng được bài của mình không nằm trong nhóm người đăng: báo riêng họ.
        let asked = before.requested_by.as_deref().and_then(|by| asked_here(tenant, by).ok());
        let asked = asked.map(|snapshot| snapshot.restore());
        crate::notice::schedule_failed(&transaction, tenant, &after, asked.as_ref()).await?;
        transaction.commit().await?;
        tracing::warn!(entry_id = %before.entry_id, schedule_id = %id, code, "content schedule failed");
        Ok(())
    }
}

/// Bản chụp quyền `requested_by` của người hẹn, ở khách `tenant`. Lịch sang khách này khi tách / gộp khách thì bản chụp còn mang
/// khách cũ: đổi thành của cùng tài khoản đó ở đây — để nguyên thì core từ chối mọi lịch, kể cả của người vẫn quản trị website này.
///
/// Không cho thêm quyền: người gọi cắt bản chụp theo quyền tài khoản đó CÒN giữ ở `tenant` (`PrincipalSnapshot::recheck`); không có
/// tài khoản hay không có quyền đăng ở đây thì lịch hỏng kèm mã lỗi, như khi họ bị thu quyền. Dòng lịch chỉ đổi khách qua core, nên bản
/// chụp mang khách khác luôn là của lượt tách / gộp.
fn asked_here(tenant: &TenantContext, requested_by: &str) -> Result<PrincipalSnapshot, Error> {
    let snapshot: PrincipalSnapshot =
        serde_json::from_str(requested_by).map_err(Error::internal)?;
    let person = snapshot.restore();
    if person.tenant_id() == tenant.id() {
        return Ok(snapshot);
    }
    Ok(person.in_tenant(tenant.id()).snapshot())
}

/// Lỗi `code` của mục `entry_id` có thể chỉ do thứ tự: trang cha chưa đăng mà còn lịch đăng đến hạn (không sau
/// `deadline`), hay trang con còn đăng mà còn lịch gỡ đến hạn. Gọi trong transaction còn giữ khoá cây. Mã khác: `false`,
/// không chạy câu nào (transaction có thể đã hỏng vì lệnh SQL lỗi).
async fn related_due(
    transaction: &TenantTx,
    entry_id: Uuid,
    code: &str,
    deadline: Timestamp,
) -> Result<bool, Error> {
    let (action, related) = match code {
        "content.parent_not_published" => {
            let entry = transaction
                .find::<EntryListing>()
                .filter(EntryListing::ID.eq(entry_id))
                .one()
                .await?;
            let Some(parent) = entry.and_then(|entry| entry.parent_id) else {
                return Ok(false);
            };
            (ScheduleAction::Publish, vec![parent])
        }
        "content.page_has_published_children" => {
            // Theo index `(tenant_id, parent_id, id)`; giới hạn số con xét để câu `IN` gọn.
            let children: Vec<(Uuid,)> = transaction
                .find::<EntryListing>()
                .filter(EntryListing::PARENT_ID.eq(Some(entry_id)))
                .order_asc(EntryListing::ID)
                .limit(500)
                .select((EntryListing::ID,))
                .all()
                .await?;
            (ScheduleAction::Unpublish, children.into_iter().map(|(id,)| id).collect())
        }
        _ => return Ok(false),
    };
    if related.is_empty() {
        return Ok(false);
    }
    transaction
        .find::<Schedule>()
        .filter(Schedule::ENTRY_ID.is_in(related))
        .filter(Schedule::STATUS.eq(PENDING.to_owned()))
        .filter(Schedule::ACTION.eq(action.as_str().to_owned()))
        .filter(Schedule::RUN_AT.lte(deadline))
        .exists()
        .await
}

/// Lịch gỡ vừa chạy đổi phiên bản của mục từ `from` sang `to` mà không đổi nội dung: lịch đăng còn chờ ghim đúng `from`
/// (hẹn "gỡ rồi đăng lại") ghim sang `to`, vẫn là bản người hẹn đã duyệt. Lịch ghim phiên bản khác (mục đã bị sửa) thì để
/// nguyên: đến giờ nó hỏng như luật.
async fn repin(
    transaction: &TenantTx,
    entry_id: Uuid,
    from: Timestamp,
    to: Timestamp,
) -> Result<(), Error> {
    transaction
        .update::<Schedule>()
        .set(Schedule::ENTRY_VERSION, Some(to))
        .filter(Schedule::ENTRY_ID.eq(entry_id))
        .filter(Schedule::STATUS.eq(PENDING.to_owned()))
        .filter(Schedule::ACTION.eq(ScheduleAction::Publish.as_str().to_owned()))
        .filter(Schedule::ENTRY_VERSION.eq(Some(from)))
        .exec()
        .await?;
    Ok(())
}

/// Lịch chờ của mục `entry_id` có giờ hẹn không sau `deadline`.
fn is_due(entry_id: Uuid, deadline: Timestamp) -> Cond<Schedule> {
    Cond::all()
        .with(Schedule::ENTRY_ID.eq(entry_id))
        .with(Schedule::STATUS.eq(PENDING.to_owned()))
        .with(Schedule::RUN_AT.lte(deadline))
}

/// Lịch đăng trễ quá [`MAX_LATE`] lúc `now`: thôi đăng. Lịch gỡ thì trễ mấy cũng gỡ: người hẹn muốn mục KHÔNG còn trên
/// website sau giờ đó, nên gỡ muộn vẫn đúng ý hơn để mục nằm lại.
fn is_missed(schedule: &Schedule, now: Timestamp) -> bool {
    schedule.action == ScheduleAction::Publish.as_str() && now > schedule.run_at + MAX_LATE
}

/// Lịch đăng `publish` là vế sau của cặp "gỡ rồi đăng lại" mà vế gỡ cũng vừa chạy trễ: lúc tới giờ đăng, mục vẫn đang đăng.
/// Khi đó đăng lại chỉ là giữ mục như trước sự cố; bỏ vế này thì lịch gỡ trễ làm mất hẳn bài người hẹn muốn còn trên website.
async fn after_late_unpublish(tenant: &TenantContext, publish: &Schedule) -> Result<bool, Error> {
    tenant
        .db()
        .read_latest()
        .find::<Schedule>()
        .filter(Schedule::ENTRY_ID.eq(publish.entry_id))
        .filter(Schedule::ACTION.eq(ScheduleAction::Unpublish.as_str().to_owned()))
        .filter(Schedule::STATUS.eq(DONE.to_owned()))
        .filter(Schedule::RUN_AT.lte(publish.run_at))
        .filter(Schedule::FINISHED_AT.gte(Some(publish.run_at)))
        .exists()
        .await
}

/// Mã lưu trong lịch cho lỗi `error` khi chạy lịch của mục `entry_id`.
fn stored_code(error: &Error, entry_id: Uuid) -> String {
    if error.kind() == ErrorKind::PreconditionFailed {
        return entry_changed().code().to_owned();
    }
    // Mục đang khoá nên chắc chắn có, và lúc hẹn người này đăng được: "không có quyền" hay "không thấy mục" ở đây nghĩa
    // là quyền đăng ở nút của mục đã bị rút sau khi hẹn (còn quyền ở nút khác nên `recheck` chưa bắt được).
    if scope::is_scope_error(error) || error.code() == not_found(entry_id).code() {
        return PERMISSION_REVOKED.to_owned();
    }
    error.code().to_owned()
}

/// Lỗi "người dùng / dữ liệu" (4xx trừ 429): chạy lại cũng vậy, nên ghi vào lịch thay vì thử lại.
fn is_rejection(error: &Error) -> bool {
    let status = error.kind().status();
    (400..500).contains(&status) && status != 429
}

/// Lý do lưu trong lịch (`error_code`): mục đổi sau khi hẹn (lịch đăng ghim phiên bản).
fn entry_changed() -> Error {
    Error::conflict(
        "content.schedule_entry_changed",
        "The entry changed after it was scheduled, so it was not published. Check it, then schedule it again.",
    )
}

/// Lý do lưu trong lịch: người hẹn không còn quyền đăng nào (cùng mã với `recheck` của core).
fn revoked() -> Error {
    Error::forbidden(
        PERMISSION_REVOKED,
        "The person who made the schedule no longer has `content.publish` or `content.publish_own`.",
    )
}

/// Lý do lưu trong lịch: máy chủ không chạy được lịch đăng trong [`MAX_LATE`] sau giờ hẹn.
fn missed() -> Error {
    Error::conflict(
        "content.schedule_missed",
        "The server could not publish the entry within a day of the scheduled time, so it was not published. Check \
         that it is still current, then publish it or schedule it again.",
    )
}

/// Lý do lưu trong lịch: hết lượt thử vì lỗi máy chủ.
fn run_failed() -> Error {
    Error::conflict(
        "content.schedule_run_failed",
        "The schedule could not run after several tries because of a server fault. Schedule it again.",
    )
}

// ---- job ---------------------------------------------------------------------------------------------------------

/// Job chạy một lịch (của khách xếp job).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RunSchedule {
    pub schedule_id: Uuid,
}

impl Job for RunSchedule {
    const KIND: &'static str = "content.run_schedule";
}

/// Chạy job lịch đăng / gỡ.
pub(crate) struct RunScheduleJob {
    service: Arc<EntryService>,
}

impl RunScheduleJob {
    pub(crate) fn new(service: Arc<EntryService>) -> Self {
        RunScheduleJob { service }
    }

    pub(crate) fn registration(service: Arc<EntryService>) -> JobRegistration {
        JobRegistration::new(RunSchedule::KIND, Arc::new(RunScheduleJob::new(service)))
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for RunScheduleJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Job này luôn được xếp cho một khách; không có khách là dữ liệu lạ: bỏ qua, không thử lại mãi.
        let Some(tenant) = &job.tenant else {
            tracing::warn!(job_id = %job.id, "content schedule job without a tenant: skipped");
            return Ok(());
        };
        let input: RunSchedule =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.service.run_schedule(tenant, input.schedule_id).await
    }

    /// Hết lượt thử (lỗi, quá giờ, panic, hay worker chết giữa lượt cuối): lịch của job thôi chờ để người dùng thấy và hẹn
    /// lại; job vẫn vào dead-letter cho người vận hành. Lỗi có thể ở một lịch đến hạn sớm hơn của cùng mục (job chạy cả
    /// chúng): lịch đó có job riêng, cũng hết lượt và cũng thành `failed`.
    async fn gave_up(&self, job: &JobContext, _error: &str) {
        let Some(tenant) = &job.tenant else { return };
        let input: RunSchedule = match serde_json::from_value(job.payload.clone()) {
            Ok(input) => input,
            Err(error) => {
                tracing::error!(job_id = %job.id, %error, "content schedule job has an unreadable payload");
                return;
            }
        };
        if let Err(error) = self.service.fail(tenant, input.schedule_id, run_failed().code()).await
        {
            tracing::error!(schedule_id = %input.schedule_id, %error, "content schedule could not be marked failed");
        }
    }
}
