//! Lịch đăng / gỡ (`content_schedule`): hẹn giờ đăng hay gỡ một mục. Đến giờ, job của chính khách đó chạy ĐÚNG đường
//! đăng / gỡ tay (`EntryService::change_status_in`, `publish.rs`): cùng event, cùng chuyển hướng tự động, cùng lưu
//! phiên bản — không có logic đăng thứ hai.
//!
//! Luật:
//! - Mỗi mục tối đa một lịch đăng và một lịch gỡ đang chờ. Tạo / huỷ cần `content.publish`; tạo cần `If-Match` như
//!   đăng tay.
//! - Lịch đăng ghim phiên bản của mục lúc hẹn (`entry_version`): người có quyền đăng duyệt đúng bản nháp đó. Mục đổi
//!   sau khi hẹn (sửa nháp, đổi chuyên mục…) thì đến giờ KHÔNG đăng, lịch thành `failed` với
//!   `content.schedule_entry_changed` — người chỉ có `content.write` không đưa được nội dung chưa duyệt lên website
//!   bằng cách sửa bài đã hẹn. Lịch gỡ không ghim: gỡ không đưa nội dung nào lên.
//! - Job (`schedules_run.rs`) chạy như người hẹn (ảnh chụp quyền `PrincipalSnapshot` lưu trong lịch, bỏ khi lịch thôi
//!   chờ) sau khi KIỂM LẠI quyền họ còn giữ: event và phiên bản ghi tên họ; quyền bị rút, tài khoản bị khoá hay key bị thu
//!   hồi sau khi hẹn thì không chạy, lịch thành `failed` với mã của core (`permission_revoked`…). Tài khoản bị xoá thì lịch còn
//!   chờ của họ thành `failed` ngay (`content.schedule_owner_deleted`), người đăng bài được báo ([`forget_user`]).
//! - Đăng / gỡ / lưu trữ / xoá tay huỷ lịch còn chờ ([`after_manual_change`]): đăng tay huỷ lịch đăng (đã đăng sớm
//!   hơn), gỡ và lưu trữ huỷ mọi lịch, xoá mục xoá lịch.
//! - Lỗi nghiệp vụ lúc chạy (`content.path_has_redirect`, `content.slug_taken`…) giữ `error_code` trong lịch, không thử
//!   lại; lỗi hạ tầng (database) để job thử lại, tối đa [`MAX_ATTEMPTS`] lần rồi lịch thành `failed`
//!   (`content.schedule_run_failed`). Lịch bị kẹt vì tiến trình chết giữa chừng có job dự phòng chạy lại một giờ sau; lịch
//!   đăng trễ quá một ngày thì không đăng nữa (`content.schedule_missed`).
//!
//! Khoá theo một thứ tự cố định: (cây trang) → dòng mục → dòng lịch. Mọi đường ghi lịch (tạo, huỷ, job, đăng tay, xoá
//! tài khoản) khoá dòng mục của lịch trước, nên chạy lần lượt với nhau và không kẹt nhau (deadlock) trên PostgreSQL;
//! riêng ghi lỗi ([`EntryService::fail`]) chỉ khoá một dòng lịch và không chờ khoá nào khác.

use autoxide_kernel::access::{AccessPath, Principal};
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::job::{EnqueueOptions, JobQueue};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::version;
use uuid::Uuid;

use crate::ai_label::{self, AiLabel};
use crate::entity::{Entry, EntryListing};
use crate::permissions::CONTENT_READ;
use crate::publish::{Action, PUBLISHED};
use crate::publish_own::{self, PublishRight};
pub(crate) use crate::schedules_events::events;
use crate::schedules_events::{ScheduleCanceled, ScheduleCreated, ScheduleFailed, snapshot};
use crate::schedules_run::{RunSchedule, SECOND_RUN_AFTER};
use crate::scope;
use crate::service::{EntryService, not_found};

/// Trạng thái của lịch.
pub(crate) const PENDING: &str = "pending";
pub(crate) const DONE: &str = "done";
pub(crate) const FAILED: &str = "failed";
pub(crate) const CANCELED: &str = "canceled";

/// Giờ hẹn sớm nhất được nhận, tính lùi từ lúc tạo: giờ đã qua trong khoảng này nghĩa là "chạy ngay khi có thể" (đồng
/// hồ máy người dùng lệch); xa hơn thì nhiều khả năng gõ nhầm (sai năm) nên từ chối.
const PAST_GRACE: Duration = Duration::from_hours(1);
/// Giờ hẹn muộn nhất: một năm tới; xa hơn nhiều khả năng là gõ nhầm.
const MAX_AHEAD: Duration = Duration::from_days(366);

/// Số lần job thử khi lỗi hạ tầng; hết lượt thì lịch thành `failed`.
pub(crate) const MAX_ATTEMPTS: i32 = 5;

/// Một lịch đăng / gỡ.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_schedule", scope = tenant)]
pub(crate) struct Schedule {
    /// UUIDv7: thứ tự id là thứ tự tạo.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu dòng; dữ liệu của cả khách mang nút gốc (`= tenant_id`). C16.
    pub org_id: Uuid,
    /// Mục được hẹn (cùng module; chỉ giữ ID).
    pub entry_id: Uuid,
    /// `publish` hay `unpublish` ([`ScheduleAction`]).
    pub action: String,
    pub run_at: Timestamp,
    /// [`PENDING`], [`DONE`], [`FAILED`] hay [`CANCELED`].
    pub status: String,
    /// Lịch đăng: phiên bản (`updated_at`) của mục mà người hẹn đã duyệt.
    pub entry_version: Option<Timestamp>,
    /// Ảnh chụp quyền của người hẹn (JSON của `PrincipalSnapshot`); `None` khi lịch thôi chờ.
    pub requested_by: Option<String>,
    /// Mã lỗi (i18n key) khi `failed`, hay lý do khi bị huỷ tự động.
    pub error_code: Option<String>,
    /// Người hẹn. Chỉ giữ ID; thành `NULL` khi tài khoản bị xoá.
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    /// Lúc lịch thôi chờ.
    pub finished_at: Option<Timestamp>,
}

/// Việc của lịch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScheduleAction {
    Publish,
    Unpublish,
}

impl ScheduleAction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ScheduleAction::Publish => "publish",
            ScheduleAction::Unpublish => "unpublish",
        }
    }

    /// Đọc từ đầu vào; sai thì lỗi trường `action`.
    pub(crate) fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "publish" => Ok(ScheduleAction::Publish),
            "unpublish" => Ok(ScheduleAction::Unpublish),
            _ => Err(Error::validation(vec![FieldError::new(
                "action",
                "invalid",
                "must be `publish` or `unpublish`",
            )])),
        }
    }

    pub(crate) fn to_action(self) -> Action {
        match self {
            ScheduleAction::Publish => Action::Publish,
            ScheduleAction::Unpublish => Action::Unpublish,
        }
    }
}

/// Kiểm bộ lọc trạng thái của danh sách lịch.
pub(crate) fn check_status_filter(raw: &str) -> Result<String, Error> {
    if [PENDING, DONE, FAILED, CANCELED].contains(&raw) {
        Ok(raw.to_owned())
    } else {
        Err(Error::validation(vec![FieldError::new(
            "status",
            "invalid",
            "must be `pending`, `done`, `failed` or `canceled`",
        )]))
    }
}

// `impl EntryService` ở file riêng (như `revisions.rs`): service vẫn là một, handler gọi `service.create_schedule(…)`.
impl EntryService {
    /// Hẹn `action` cho mục `entry_id` lúc `run_at`. `expected`: phiên bản đọc được (`If-Match`); khác thì 412. Lịch
    /// đăng ghim phiên bản hiện tại của mục (kể cả khi `If-Match: *`).
    pub(crate) async fn create_schedule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        action: ScheduleAction,
        run_at: Timestamp,
        expected: Option<Timestamp>,
    ) -> Result<Schedule, Error> {
        let now = Timestamp::now();
        if run_at < now - PAST_GRACE || run_at > now + MAX_AHEAD {
            return Err(Error::validation(vec![FieldError::new(
                "run_at",
                "out_of_range",
                "must be from one hour ago to one year ahead (UTC)",
            )]));
        }
        check_requester(principal)?;
        let requested_by = serde_json::to_string(&principal.snapshot()).map_err(Error::internal)?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng mục: các lệnh tạo / huỷ / chạy lịch và đăng tay của cùng mục chạy lần lượt.
        let entry = lock_entry(&transaction, entry_id).await?.ok_or_else(|| not_found(entry_id))?;
        // `content.publish` ở nút của mục, hay `content.publish_own` với mục của mình (ngoài phạm vi đọc: 404), trước
        // phiên bản.
        let right = publish_own::require(&transaction, principal, &entry).await?;
        if expected.is_some_and(|expected| expected != entry.updated_at) {
            return Err(version::changed());
        }
        // Gỡ ẩn đổi phiên bản mục nên lịch đăng hẹn trong lúc ẩn không bao giờ chạy được: từ chối ngay.
        if action == ScheduleAction::Publish && entry.restricted {
            return Err(crate::restrictions::entry_restricted(entry_id));
        }
        // Người viết hẹn bài `ai_generated` của mình: đến giờ chắc chắn bị từ chối (`ai_label::at_publish`), nên báo ngay.
        if action == ScheduleAction::Publish && right == PublishRight::Own {
            let row = ai_label::find(&transaction, entry_id).await?;
            if row.is_some_and(|row| row.label() == AiLabel::Generated) {
                return Err(ai_label::review_required(entry_id));
            }
        }
        let pending = pending_of(&transaction, entry_id).await?;
        if let Some(same) = pending.iter().find(|row| row.action == action.as_str()) {
            return Err(schedule_exists(same.id));
        }
        // Lịch gỡ cần thứ để gỡ: mục đang đăng, hay một lịch đăng chạy trước nó.
        if action == ScheduleAction::Unpublish
            && entry.status != PUBLISHED
            && !pending
                .iter()
                .any(|row| row.action == ScheduleAction::Publish.as_str() && row.run_at < run_at)
        {
            return Err(Error::conflict("content.not_published", "Entry `{id}` is not published.")
                .with_param("id", entry_id));
        }
        let row = Schedule {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: entry.org_id,
            entry_id,
            action: action.as_str().to_owned(),
            run_at,
            status: PENDING.to_owned(),
            entry_version: (action == ScheduleAction::Publish).then_some(entry.updated_at),
            requested_by: Some(requested_by),
            error_code: None,
            created_by: Some(principal.user_id()),
            created_at: now,
            finished_at: None,
        };
        transaction.insert(row.clone()).exec().await?;
        // Job của chính khách, cùng transaction: lịch không lưu được thì không có job. Khoá theo lịch: mỗi job một lần. Job
        // thứ hai là dự phòng cho lịch bị kẹt (`schedules_run.rs`). Không quét định kỳ mọi khách để tìm lịch kẹt: job của
        // cả database không có khách nên không chạy lịch, cũng không ghi event cho khách được.
        enqueue_runs(&transaction, tenant, &row, &format!("schedule:{}", row.id)).await?;
        self.outbox()
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                crate::events::subject(entry_id),
                &ScheduleCreated(Change::created(snapshot(&row))),
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(entry_id = %entry_id, schedule_id = %row.id, action = action.as_str(), "content schedule created");
        Ok(row)
    }

    /// Các lịch của mục `entry_id`, mới tạo trước (trừ khi request nói khác).
    pub(crate) async fn list_schedules(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Schedule>, Error> {
        let read = tenant.db().read();
        let entry = read
            .find::<EntryListing>()
            .filter(EntryListing::ID.eq(entry_id))
            .one()
            .await?
            .ok_or_else(|| not_found(entry_id))?;
        scope::read(principal, &read, &CONTENT_READ, entry.org_id, || not_found(entry_id)).await?;
        read.find::<Schedule>()
            .filter(Schedule::ENTRY_ID.eq(entry_id))
            .page(Schedule::ID, page)
            .await
    }

    /// Các lịch của khách (lọc theo trạng thái nếu có), mới tạo trước (trừ khi request nói khác).
    pub(crate) async fn list_all_schedules(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        status: Option<String>,
        page: &PageRequest,
    ) -> Result<Page<Schedule>, Error> {
        // Phạm vi `content.read` (nút của mục, chép vào lịch): index `(tenant_id, org_id, id)`.
        let no_owner: Option<autoxide_kernel::db::Col<Schedule, Uuid>> = None;
        let scope = principal.scope(&CONTENT_READ, Schedule::ORG_ID, no_owner)?;
        let read = tenant.db().read();
        let mut find = read.find::<Schedule>().filter(scope);
        if let Some(status) = status {
            find = find.filter(Schedule::STATUS.eq(check_status_filter(&status)?));
        }
        find.page(Schedule::ID, page).await
    }

    /// Lịch `id` của mục `entry_id`.
    pub(crate) async fn get_schedule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        id: Uuid,
    ) -> Result<Schedule, Error> {
        let read = tenant.db().read();
        let schedule = read
            .find::<Schedule>()
            .filter(Schedule::ID.eq(id))
            .filter(Schedule::ENTRY_ID.eq(entry_id))
            .one()
            .await?
            .ok_or_else(|| schedule_not_found(id))?;
        scope::read(principal, &read, &CONTENT_READ, schedule.org_id, || schedule_not_found(id))
            .await?;
        Ok(schedule)
    }

    /// Huỷ lịch `id` (đang chờ) của mục `entry_id`. Không cần `If-Match`: huỷ không ghi đè nội dung nào, và lịch đã
    /// chạy / đã huỷ thì 409.
    pub(crate) async fn cancel_schedule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        id: Uuid,
    ) -> Result<Schedule, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Dòng mục trước, dòng lịch sau (thứ tự khoá chung của file này).
        let entry = lock_entry(&transaction, entry_id).await?.ok_or_else(|| not_found(entry_id))?;
        publish_own::require(&transaction, principal, &entry).await?;
        let before = transaction
            .find::<Schedule>()
            .filter(Schedule::ID.eq(id))
            .filter(Schedule::ENTRY_ID.eq(entry_id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| schedule_not_found(id))?;
        if before.status != PENDING {
            return Err(Error::conflict(
                "content.schedule_not_pending",
                "Schedule `{id}` is no longer waiting (it is `{status}`).",
            )
            .with_param("id", id)
            .with_param("status", &before.status));
        }
        let after = finish(&transaction, &before, CANCELED, None).await?;
        self.outbox()
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                crate::events::subject(entry_id),
                &ScheduleCanceled(Change::updated(snapshot(&before), snapshot(&after))),
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(entry_id = %entry_id, schedule_id = %id, "content schedule canceled");
        Ok(after)
    }
}

/// Khoá dòng mục `entry_id` trong `transaction`; `None` khi không có.
pub(crate) async fn lock_entry(
    transaction: &TenantTx,
    entry_id: Uuid,
) -> Result<Option<Entry>, Error> {
    transaction.find::<Entry>().filter(Entry::ID.eq(entry_id)).for_update().one().await
}

/// Các lịch đang chờ của mục `entry_id` (đã khoá dòng mục), khoá luôn dòng lịch.
async fn pending_of(transaction: &TenantTx, entry_id: Uuid) -> Result<Vec<Schedule>, Error> {
    transaction
        .find::<Schedule>()
        .filter(Schedule::ENTRY_ID.eq(entry_id))
        .filter(Schedule::STATUS.eq(PENDING.to_owned()))
        .order_asc(Schedule::RUN_AT)
        .for_update()
        .all()
        .await
}

/// Xếp hai job của lịch `row` (đúng giờ, và dự phòng) với khoá chống trùng `key`, trong `transaction`.
async fn enqueue_runs(
    transaction: &TenantTx,
    tenant: &TenantContext,
    row: &Schedule,
    key: &str,
) -> Result<(), Error> {
    for (key, at) in
        [(key.to_owned(), row.run_at), (format!("{key}:again"), row.run_at + SECOND_RUN_AFTER)]
    {
        let options =
            EnqueueOptions::default().run_at(at).unique_key(key).max_attempts(MAX_ATTEMPTS);
        queue().enqueue(transaction, tenant, &RunSchedule { schedule_id: row.id }, options).await?;
    }
    Ok(())
}

/// Lịch `row` (đang chờ, đã khoá) thôi chờ với trạng thái `status`; bỏ ảnh chụp quyền. Trả lịch sau khi đổi.
pub(crate) async fn finish(
    transaction: &TenantTx,
    row: &Schedule,
    status: &str,
    code: Option<&str>,
) -> Result<Schedule, Error> {
    let now = Timestamp::now();
    let changed = transaction
        .update::<Schedule>()
        .set(Schedule::STATUS, status.to_owned())
        .set(Schedule::ERROR_CODE, code.map(str::to_owned))
        .set(Schedule::REQUESTED_BY, None)
        .set(Schedule::FINISHED_AT, Some(now))
        .filter(Schedule::ID.eq(row.id))
        .filter(Schedule::STATUS.eq(PENDING.to_owned()))
        .exec()
        .await?;
    if changed == 0 {
        // Không xảy ra khi dòng đã khoá; để an toàn nếu database không khoá được.
        return Err(version::changed());
    }
    Ok(Schedule {
        status: status.to_owned(),
        error_code: code.map(str::to_owned),
        requested_by: None,
        finished_at: Some(now),
        ..row.clone()
    })
}

/// Đăng / gỡ / lưu trữ TAY mục `entry_id` (trong transaction của lệnh đó, dòng mục đã khoá): huỷ lịch còn chờ mà việc
/// tay đã thay. Đăng tay huỷ lịch đăng (lịch gỡ ở lại: vẫn muốn gỡ đúng giờ); gỡ / lưu trữ huỷ mọi lịch (người dùng
/// vừa cho mục thôi đăng, lịch đăng không được đưa nó lên lại).
pub(crate) async fn after_manual_change(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    entry_id: Uuid,
    action: Action,
) -> Result<(), Error> {
    let only = match action {
        // Chỉ lịch đăng.
        Action::Publish => Some(ScheduleAction::Publish.as_str()),
        // Mọi lịch.
        Action::Unpublish | Action::Archive => None,
        Action::Unarchive => return Ok(()),
    };
    let pending = pending_of(transaction, entry_id).await?;
    for row in pending.iter().filter(|row| only.is_none_or(|only| row.action == only)) {
        let after = finish(transaction, row, CANCELED, Some(superseded().code())).await?;
        outbox
            .record(
                transaction,
                tenant,
                Actor::from(principal),
                crate::events::subject(entry_id),
                &ScheduleCanceled(Change::updated(snapshot(row), snapshot(&after))),
            )
            .await?;
    }
    Ok(())
}

/// Mục `entry_id` đang bị xoá (trong `transaction`): xoá mọi lịch của nó. Job còn chờ thấy không còn lịch thì bỏ qua.
pub(crate) async fn delete_for_entry(transaction: &TenantTx, entry_id: Uuid) -> Result<u64, Error> {
    transaction.delete::<Schedule>().filter(Schedule::ENTRY_ID.eq(entry_id)).exec().await
}

/// Tài khoản `user_id` bị xoá: lịch còn chờ của họ thành `failed` ngay (`content.schedule_owner_deleted`), kèm event và tin báo người
/// đăng bài như mọi lịch hỏng; mọi lịch bỏ dấu người hẹn và ảnh chụp quyền. Cả lịch GỠ cũng không chạy nữa, như khi người hẹn mất
/// quyền: không ai còn chịu trách nhiệm cho lệnh đó, và người bị cho nghỉ có thể đã hẹn gỡ cả website. Nhưng phải có người biết, vì
/// bài hết hạn sẽ nằm lại; báo ngay chứ không đợi tới giờ hẹn thì họ còn kịp hẹn lại.
///
/// `outbox` là `None` khi module đang tắt: không có event, còn job báo tin nằm chờ tới khi module được bật lại. Gọi sau khi đã khoá cây
/// và dòng mục (`People::forget_user`). Chạy hai lần an toàn.
pub(crate) async fn forget_user(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    user_id: Uuid,
) -> Result<(), Error> {
    // Thứ tự khoá chung: dòng mục trước dòng lịch. Khoá các mục có lịch chờ của người đó (theo id, một thứ tự cố định)
    // rồi mới đổi lịch — không thì câu `UPDATE` dưới đây khoá dòng lịch theo thứ tự quét, ngược với lệnh tay đang giữ
    // dòng mục và khoá lịch của nó, và PostgreSQL có thể báo kẹt khoá.
    let rows: Vec<(Uuid,)> = transaction
        .find::<Schedule>()
        .filter(Schedule::CREATED_BY.eq(Some(user_id)))
        .filter(Schedule::STATUS.eq(PENDING.to_owned()))
        .select((Schedule::ENTRY_ID,))
        .all()
        .await?;
    let mut entries: Vec<Uuid> = rows.into_iter().map(|(id,)| id).collect();
    entries.sort_unstable();
    entries.dedup();
    for chunk in entries.chunks(500) {
        // Đọc qua `EntryListing` (cùng bảng, không thân bài): chỉ cần khoá dòng.
        transaction
            .find::<EntryListing>()
            .filter(EntryListing::ID.is_in(chunk.to_vec()))
            .order_asc(EntryListing::ID)
            .for_update()
            .all()
            .await?;
    }
    let waiting = transaction
        .find::<Schedule>()
        .filter(Schedule::CREATED_BY.eq(Some(user_id)))
        .filter(Schedule::STATUS.eq(PENDING.to_owned()))
        .order_asc(Schedule::ID)
        .for_update()
        .all()
        .await?;
    let code = owner_deleted().code().to_owned();
    for before in &waiting {
        let after = finish(transaction, before, FAILED, Some(&code)).await?;
        if let Some(outbox) = outbox {
            let change = Change::updated(snapshot(before), snapshot(&after));
            let (about, event) = (crate::events::subject(before.entry_id), ScheduleFailed(change));
            outbox.record(transaction, tenant, Actor::system(), about, &event).await?;
        }
        // Người hẹn không còn để nhận tin riêng.
        crate::notice::schedule_failed(transaction, tenant, &after, None).await?;
    }
    transaction
        .update::<Schedule>()
        .set(Schedule::CREATED_BY, None)
        .set(Schedule::REQUESTED_BY, None)
        .filter(Schedule::CREATED_BY.eq(Some(user_id)))
        .exec()
        .await?;
    if !waiting.is_empty() {
        tracing::warn!(
            schedules = waiting.len(),
            "waiting content schedules failed: the account that made them was deleted"
        );
    }
    Ok(())
}

/// Chỉ người vào khách TRỰC TIẾP mới hẹn được: lối vào tạm (hỗ trợ, uỷ quyền, nhân sự nền tảng, "xem như") chỉ đúng lúc
/// request, mà job chạy sau không kiểm lại được lối vào đó (`recheck` của core cũng từ chối; ở đây báo sớm lúc hẹn).
fn check_requester(principal: &Principal) -> Result<(), Error> {
    let temporary = principal.operator_from().is_some()
        || principal.viewer().is_some()
        || matches!(principal.access(), AccessPath::Delegation(_) | AccessPath::Support(_));
    if temporary {
        return Err(Error::forbidden(
            "content.schedule_not_allowed",
            "Only someone who signed in to this website directly can schedule: support, delegated, platform staff and \
             view-as access cannot, as the schedule runs later without them.",
        ));
    }
    Ok(())
}

/// Lý do lưu trong lịch bị huỷ: đăng / gỡ / lưu trữ tay.
fn superseded() -> Error {
    Error::conflict(
        "content.schedule_superseded",
        "The schedule was canceled because the entry was published, taken down, archived or hidden for legal reasons by hand.",
    )
}

/// Lý do lưu trong lịch không chạy được: tài khoản hẹn đã bị xoá.
pub(crate) fn owner_deleted() -> Error {
    Error::conflict(
        "content.schedule_owner_deleted",
        "The schedule will not run because the account that made it was deleted. Schedule it again from another account.",
    )
}

fn schedule_exists(id: Uuid) -> Error {
    Error::conflict(
        "content.schedule_exists",
        "The entry already has a waiting schedule of this kind (`{id}`); cancel it first.",
    )
    .with_param("id", id)
}

pub(crate) fn schedule_not_found(id: Uuid) -> Error {
    Error::not_found("content.schedule_not_found", "This entry has no schedule `{id}`.")
        .with_param("id", id)
}

/// Hàng đợi job của module (như `revisions::queue`): dựng tại chỗ cho cùng kết quả với `StartContext::kernel`.
fn queue() -> JobQueue {
    JobQueue::new("content")
}
