//! Hạn lưu của bài gửi.
//!
//! - Mỗi bài mang `expires_at`, đặt lúc nhận theo hạn của form (spam 30 ngày). [`Cleanup`] chạy hằng giờ, xoá hẳn bài quá hạn của
//!   mọi khách, kể cả khi module tắt.
//! - Form rút ngắn hạn lưu: [`ApplyJob`] rút hạn của các bài cũ theo. Kéo dài hạn thì không đụng bài cũ — người gửi đã được
//!   báo hạn cũ.

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::db::{AllTenants, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{Job, JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
use autoxide_kernel::tenancy::{CrossTenant, TenantContext};
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::forms::entity::{FormRow, SubmissionEmailRow, SubmissionPhoneRow, SubmissionRow};
use crate::forms::rules::{RETENTION_DEFAULT_DAYS, SPAM_RETENTION_DAYS, plus_days};

pub(crate) const CLEANUP: &str = "engage.cleanup_form_submissions";

/// Lý do job rời bộ lọc khách: kernel chỉ nhận lý do khai trong manifest.
pub(crate) const SWEEP: CrossTenant = CrossTenant::new(
    "engage.cleanup_form_submissions",
    "Delete the form submissions of every tenant that are past their retention time.",
);

/// Số bài xoá mỗi transaction.
const BATCH: u64 = 500;
/// Trần số lượt một lần chạy (một triệu bài): job luôn kết thúc, phần còn lại để lần sau.
const ROUNDS_MAX: usize = 2_000;

pub(crate) fn schedule() -> Schedule {
    Schedule::new(CLEANUP, CLEANUP, Duration::from_secs(3_600))
}

pub(crate) fn job() -> JobRegistration {
    JobRegistration::new(CLEANUP, Arc::new(Cleanup))
}

pub(crate) fn policies() -> [RetentionPolicy; 2] {
    [
        RetentionPolicy::new(
            "engage.form_submissions",
            "What visitors send through website forms, with the proof of their consent: deleted after the number of \
             days set on each form (365 unless set, at most 3,650). The notification mail sent to the form's `notify_emails` \
             also holds the answers: the mail queue keeps it for days after sending, the mailboxes as long as their owners do.",
            DataCategory::Basic,
            Keep::Days(RETENTION_DEFAULT_DAYS.unsigned_abs()),
        ),
        RetentionPolicy::new(
            "engage.form_spam",
            "Form submissions held or marked as spam.",
            DataCategory::Basic,
            Keep::Days(SPAM_RETENTION_DAYS.unsigned_abs()),
        ),
    ]
}

pub(crate) struct Cleanup;

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let everyone = job.sweep_all_tenants(&SWEEP)?;
        let now = Timestamp::now();
        let mut removed = 0;
        for _ in 0..ROUNDS_MAX {
            // Tìm bằng câu đọc: thường không có gì hết hạn, và khi đó không chiếm khoá ghi (SQLite chỉ có một).
            let ids: Vec<Uuid> = everyone
                .read_latest()
                .find::<SubmissionRow>()
                .filter(SubmissionRow::EXPIRES_AT.lt(now))
                .select((SubmissionRow::ID,))
                .limit(BATCH)
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id)
                .collect();
            if ids.is_empty() {
                break;
            }
            let (everyone, ids) = (&everyone, &ids);
            removed +=
                everyone.write_with_retry(move || delete_expired(everyone, ids, now)).await?;
        }
        tracing::info!(removed, "expired form submissions deleted");
        Ok(())
    }
}

/// Xoá các bài `ids` nếu vẫn quá hạn; bài vừa được bỏ khỏi spam (hạn dài ra) thì giữ, cùng các dòng email và số điện thoại của nó.
async fn delete_expired(
    everyone: &AllTenants<'_>,
    ids: &[Uuid],
    now: Timestamp,
) -> Result<u64, Error> {
    let transaction = everyone.begin_write().await?;
    let removed = transaction
        .delete::<SubmissionRow>()
        .filter(SubmissionRow::ID.is_in(ids.iter().copied()))
        .filter(SubmissionRow::EXPIRES_AT.lt(now))
        .exec()
        .await?;
    let kept: Vec<(Uuid,)> = transaction
        .find::<SubmissionRow>()
        .filter(SubmissionRow::ID.is_in(ids.iter().copied()))
        .select((SubmissionRow::ID,))
        .all()
        .await?;
    let gone = || ids.iter().copied().filter(|id| !kept.contains(&(*id,)));
    transaction
        .delete::<SubmissionEmailRow>()
        .filter(SubmissionEmailRow::SUBMISSION_ID.is_in(gone()))
        .exec()
        .await?;
    transaction
        .delete::<SubmissionPhoneRow>()
        .filter(SubmissionPhoneRow::SUBMISSION_ID.is_in(gone()))
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(removed)
}

/// Job rút hạn các bài cũ của một form theo hạn mới của nó (của khách xếp job).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ApplyRetention {
    pub form_id: Uuid,
}

impl Job for ApplyRetention {
    const KIND: &'static str = "engage.apply_form_retention";
}

pub(crate) struct ApplyJob;

pub(crate) fn apply_job() -> JobRegistration {
    JobRegistration::new(ApplyRetention::KIND, Arc::new(ApplyJob))
}

#[autoxide_kernel::async_trait]
impl JobHandler for ApplyJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: ApplyRetention =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let Some(tenant) = &job.tenant else {
            return Err(Error::internal("a form retention job needs its tenant"));
        };
        let db = tenant.db();
        let read = db.read_latest();
        let form = read.find::<FormRow>().filter(FormRow::ID.eq(payload.form_id));
        // Hạn hiện tại của form, không phải hạn lúc xếp job: rút nhiều lần thì job nào cũng ra cùng kết quả.
        let Some(form) = form.one().await? else { return Ok(()) };
        let mut after = Uuid::nil();
        loop {
            let rows: Vec<(Uuid, Timestamp, Timestamp)> = read
                .find::<SubmissionRow>()
                .filter(SubmissionRow::FORM_ID.eq(form.id))
                .filter(SubmissionRow::ID.gt(after))
                .select((SubmissionRow::ID, SubmissionRow::CREATED_AT, SubmissionRow::KEPT_UNTIL))
                .order_asc(SubmissionRow::ID)
                .limit(BATCH)
                .all()
                .await?;
            let Some((last, ..)) = rows.last() else { return Ok(()) };
            after = *last;
            let late: Vec<(Uuid, Timestamp)> = rows
                .into_iter()
                .map(|(id, sent, kept)| (id, kept, plus_days(sent, form.retention_days)))
                .filter(|(_, kept, limit)| kept > limit)
                .map(|(id, _, limit)| (id, limit))
                .collect();
            if !late.is_empty() {
                let late = &late;
                db.write_with_retry(move || shorten(tenant, late)).await?;
            }
        }
    }
}

/// Rút hạn từng bài về `limit`. Điều kiện nằm trong câu `UPDATE` nên hạn chỉ ngắn đi, kể cả khi bài vừa đổi ở nơi khác.
async fn shorten(tenant: &TenantContext, late: &[(Uuid, Timestamp)]) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    for (id, limit) in late {
        transaction
            .update::<SubmissionRow>()
            .set(SubmissionRow::KEPT_UNTIL, *limit)
            .filter(SubmissionRow::ID.eq(*id))
            .filter(SubmissionRow::KEPT_UNTIL.gt(*limit))
            .exec()
            .await?;
        transaction
            .update::<SubmissionRow>()
            .set(SubmissionRow::EXPIRES_AT, *limit)
            .filter(SubmissionRow::ID.eq(*id))
            .filter(SubmissionRow::EXPIRES_AT.gt(*limit))
            .exec()
            .await?;
    }
    transaction.commit().await
}
