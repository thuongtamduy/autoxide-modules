//! Hộp thư của form: danh sách bài gửi, đổi trạng thái, xoá; tìm và xoá mọi bài của một email (yêu cầu của chủ dữ liệu).
//!
//! Mỗi lần trả câu trả lời ra đều ghi nhật ký đọc dữ liệu nhạy cảm (`SensitiveReads`): ai, lúc nào, bài nào.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Col, Cond, Executor, Handle, InTenant, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::forms::answers::Answers;
use crate::forms::entity::{
    FormRow, SubmissionEmailRow, SubmissionPhoneRow, SubmissionRow, VersionRow, from_json,
};
use crate::forms::events::{SubmissionDeleted, SubmissionUpdated, submission_subject};
use crate::forms::fields::Field;
use crate::forms::rules::{SPAM_RETENTION_DAYS, form_not_found, plus_days, submission_not_found};
use crate::forms::scope;
use crate::forms::service::FormService;
use crate::forms::submit::Consent;
use crate::permissions::{FORMS_DELETE, FORMS_EXPORT, FORMS_READ, FORMS_REVIEW};
use crate::row_version::next_version;

/// Trạng thái của một bài gửi.
pub(crate) const NEW: &str = "new";
pub(crate) const READ: &str = "read";
pub(crate) const ARCHIVED: &str = "archived";
pub(crate) const SPAM: &str = "spam";

/// Số bài xoá mỗi lượt khi xoá nhiều bài: transaction ngắn, và không vượt trần tham số của database.
pub(crate) const BATCH: u64 = 500;

/// Các trường của một phiên bản form.
#[derive(Debug, Clone)]
pub(crate) struct Definition {
    pub default_locale: String,
    pub fields: Vec<Field>,
}

/// Một bài gửi kèm các trường của ĐÚNG phiên bản lúc gửi.
#[derive(Debug, Clone)]
pub(crate) struct Submission {
    pub row: SubmissionRow,
    pub answers: Answers,
    pub consents: Vec<Consent>,
    /// Dùng chung giữa các bài cùng phiên bản (`Arc`): định nghĩa lớn, không chép cho từng bài.
    pub definition: Arc<Definition>,
}

impl FormService {
    /// Một trang bài gửi của form `form_id`, mới nhất trước. Không lọc `status` thì bỏ qua bài spam.
    pub(crate) async fn list_submissions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        form_id: Uuid,
        status: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Submission>, Error> {
        let status = status.map(|status| check_status(status, "status")).transpose()?;
        let read = tenant.db().read();
        self.readable_form(principal, &read, &FORMS_READ, form_id).await?;
        let rows = read
            .find::<SubmissionRow>()
            .filter(SubmissionRow::FORM_ID.eq(form_id))
            .filter(with_status(status))
            .page(SubmissionRow::ID, page)
            .await?;
        let data = load_definitions(&read, rows.data).await?;
        self.log_read(tenant, principal, &data).await?;
        Ok(Page { data, pagination: rows.pagination })
    }

    pub(crate) async fn get_submission(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Submission, Error> {
        let read = tenant.db().read_latest();
        let row = read.find::<SubmissionRow>().filter(SubmissionRow::ID.eq(id)).one().await?;
        let row = row.ok_or_else(submission_not_found)?;
        scope::read(principal, &read, &FORMS_READ, row.org_id, submission_not_found).await?;
        let mut found = load_definitions(&read, vec![row]).await?;
        self.log_read(tenant, principal, &found).await?;
        found.pop().ok_or_else(submission_not_found)
    }

    /// Đổi trạng thái một bài. Trả dòng sau khi đổi; nơi gọi không trả câu trả lời ra (người có `review` có thể không có
    /// `read`).
    pub(crate) async fn set_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        status: &str,
        expected: Option<Timestamp>,
    ) -> Result<SubmissionRow, Error> {
        let status = check_status(status, "status")?;
        let transaction = tenant.db().begin_write().await?;
        let before = lock_submission(&transaction, principal, &FORMS_REVIEW, id, expected).await?;
        let mut after = SubmissionRow {
            status: status.to_owned(),
            updated_at: next_version(before.updated_at),
            ..before.clone()
        };
        let (was_spam, is_spam) = (before.status == SPAM, status == SPAM);
        if is_spam && !was_spam {
            after.spam_reason = Some("manual".to_owned());
            // Spam xoá sớm hơn; không bao giờ kéo dài hạn đang có.
            let soon = plus_days(Timestamp::now(), SPAM_RETENTION_DAYS);
            after.expires_at = before.expires_at.min(soon);
        } else if was_spam && !is_spam {
            after.spam_reason = None;
            after.expires_at = before.kept_until;
        }
        transaction
            .update::<SubmissionRow>()
            .set(SubmissionRow::STATUS, after.status.clone())
            .set(SubmissionRow::SPAM_REASON, after.spam_reason.clone())
            .set(SubmissionRow::UPDATED_AT, after.updated_at)
            .set(SubmissionRow::EXPIRES_AT, after.expires_at)
            .filter(SubmissionRow::ID.eq(id))
            .exec()
            .await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                submission_subject(id),
                &SubmissionUpdated(Change::updated((&before).into(), (&after).into())),
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá hẳn một bài gửi.
    pub(crate) async fn delete_submission(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        // Đụng độ khoá với việc xoá khác (job dọn, xoá cả form) thì chạy lại thay vì báo lỗi. `move || async move`: mỗi lượt
        // tạo một future mới, cùng mượn các tham chiếu ở trên.
        let run = move || self.delete_submission_once(tenant, principal, id, expected);
        tenant.db().write_with_retry(run).await
    }

    async fn delete_submission_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let row = lock_submission(&transaction, principal, &FORMS_DELETE, id, expected).await?;
        delete_rows(&transaction, vec![id]).await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                submission_subject(id),
                &SubmissionDeleted(Change::deleted((&row).into())),
            )
            .await?;
        transaction.commit().await
    }

    /// Mọi bài gửi (kể cả spam) có `email` trong câu trả lời, ở mọi form trong phạm vi quyền: để trả lời yêu cầu xem / nhận
    /// dữ liệu của chính người đó.
    pub(crate) async fn submissions_of_email(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
        page: &PageRequest,
    ) -> Result<Page<Submission>, Error> {
        let email = check_email(email)?;
        let read = tenant.db().read_latest();
        let visible = visible(principal, &FORMS_EXPORT)?;
        let rows = read
            .find::<SubmissionRow>()
            .filter(visible)
            .filter(SubmissionRow::ID.in_sub(of_email(&read, email)))
            .page(SubmissionRow::ID, page)
            .await?;
        let data = load_definitions(&read, rows.data).await?;
        self.log_read(tenant, principal, &data).await?;
        Ok(Page { data, pagination: rows.pagination })
    }

    /// Xoá hẳn mọi bài gửi có `email` trong câu trả lời, ở mọi form trong phạm vi quyền. Trả số bài đã xoá. Chạy lại vô hại.
    pub(crate) async fn erase_email(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
    ) -> Result<u64, Error> {
        let email = check_email(email)?;
        let mut erased = 0;
        // Từng lượt một transaction ngắn; dừng giữa chừng (mất kết nối) thì gọi lại xoá nốt.
        loop {
            let email = email.as_str();
            let run = move || self.erase_batch(tenant, principal, email);
            let removed = tenant.db().write_with_retry(run).await?;
            if removed == 0 {
                break;
            }
            erased += removed;
        }
        // Không ghi địa chỉ vào log.
        tracing::info!(erased, "form submissions of an email address deleted");
        Ok(erased)
    }

    /// Xoá một lượt bài có `email`; trả số bài đã xoá.
    async fn erase_batch(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
    ) -> Result<u64, Error> {
        let transaction = tenant.db().begin_write().await?;
        let rows = transaction
            .find::<SubmissionRow>()
            .for_update()
            .filter(visible(principal, &FORMS_DELETE)?)
            .filter(SubmissionRow::ID.in_sub(of_email(&transaction, email.to_owned())))
            .order_asc(SubmissionRow::ID)
            .limit(BATCH)
            .all()
            .await?;
        if rows.is_empty() {
            transaction.rollback().await?;
            return Ok(0);
        }
        delete_rows(&transaction, rows.iter().map(|row| row.id).collect()).await?;
        for row in &rows {
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::from(principal),
                    submission_subject(row.id),
                    &SubmissionDeleted(Change::deleted(row.into())),
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(rows.len() as u64)
    }

    /// Form `id` mà người gọi có `permission` ở nút của nó.
    pub(super) async fn readable_form<D: Handle<Access = InTenant> + Executor>(
        &self,
        principal: &Principal,
        db: &D,
        permission: &ScopedPermission,
        id: Uuid,
    ) -> Result<FormRow, Error> {
        let row = find_form(db, id).await?;
        scope::read(principal, db, permission, row.org_id, form_not_found).await?;
        Ok(row)
    }

    async fn log_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        read: &[Submission],
    ) -> Result<(), Error> {
        let ids: Vec<Uuid> = read.iter().map(|submission| submission.row.id).collect();
        let fields = ["answers", "consents"];
        self.reads
            .record(tenant, principal, "engage", "engage.form_submission", &ids, &fields)
            .await
    }
}

/// Lọc theo trạng thái; không nêu thì mọi bài trừ spam.
pub(super) fn with_status(status: Option<&str>) -> Cond<SubmissionRow> {
    match status {
        Some(status) => SubmissionRow::STATUS.eq(status.to_owned()),
        None => SubmissionRow::STATUS.ne(SPAM.to_owned()),
    }
}

pub(super) fn check_status<'a>(status: &'a str, field: &str) -> Result<&'a str, Error> {
    if matches!(status, NEW | READ | ARCHIVED | SPAM) {
        return Ok(status);
    }
    Err(Error::validation(vec![FieldError::new(
        field,
        "choice",
        "must be `new`, `read`, `archived` or `spam`",
    )]))
}

fn check_email(raw: &str) -> Result<String, Error> {
    modules_common::contact::normalized(raw).ok_or_else(|| {
        Error::validation(vec![FieldError::new(
            "email",
            "email",
            "must be an email address like `name@example.com`",
        )])
    })
}

/// Các bài ở nút mà `permission` của người gọi với tới.
fn visible(
    principal: &Principal,
    permission: &ScopedPermission,
) -> Result<Cond<SubmissionRow>, Error> {
    let no_owner: Option<Col<SubmissionRow, Uuid>> = None;
    principal.scope(permission, SubmissionRow::ORG_ID, no_owner)
}

/// ID các bài có `email` trong câu trả lời.
pub(super) fn of_email<D: Handle<Access = InTenant>>(
    db: &D,
    email: String,
) -> autoxide_kernel::db::Sub<SubmissionEmailRow, Uuid> {
    db.sub(SubmissionEmailRow::SUBMISSION_ID).filter(SubmissionEmailRow::EMAIL.eq(email))
}

/// ID các bài có số `phone` (dạng quốc tế) trong câu trả lời.
pub(super) fn of_phone<D: Handle<Access = InTenant>>(
    db: &D,
    phone: String,
) -> autoxide_kernel::db::Sub<SubmissionPhoneRow, Uuid> {
    db.sub(SubmissionPhoneRow::SUBMISSION_ID).filter(SubmissionPhoneRow::PHONE.eq(phone))
}

async fn find_form<D: Handle<Access = InTenant>>(db: &D, id: Uuid) -> Result<FormRow, Error> {
    db.find::<FormRow>().filter(FormRow::ID.eq(id)).one().await?.ok_or_else(form_not_found)
}

/// Bài `id` đọc và khoá trong transaction ghi: kiểm quyền rồi mới kiểm phiên bản.
async fn lock_submission(
    transaction: &TenantTx,
    principal: &Principal,
    permission: &ScopedPermission,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<SubmissionRow, Error> {
    let row = transaction
        .find::<SubmissionRow>()
        .for_update()
        .filter(SubmissionRow::ID.eq(id))
        .one()
        .await?
        .ok_or_else(submission_not_found)?;
    scope::write(principal, transaction, permission, row.org_id, submission_not_found).await?;
    if expected.is_some_and(|expected| expected != row.updated_at) {
        return Err(version::changed());
    }
    Ok(row)
}

/// Xoá các bài `ids` cùng dòng email và số điện thoại của chúng. Mọi nơi xoá đều theo MỘT thứ tự — bài, email, số — để hai việc xoá cùng
/// lúc không chờ khoá của nhau thành vòng.
pub(super) async fn delete_rows(transaction: &TenantTx, ids: Vec<Uuid>) -> Result<u64, Error> {
    let removed = transaction
        .delete::<SubmissionRow>()
        .filter(SubmissionRow::ID.is_in(ids.iter().copied()))
        .exec()
        .await?;
    transaction
        .delete::<SubmissionEmailRow>()
        .filter(SubmissionEmailRow::SUBMISSION_ID.is_in(ids.iter().copied()))
        .exec()
        .await?;
    transaction
        .delete::<SubmissionPhoneRow>()
        .filter(SubmissionPhoneRow::SUBMISSION_ID.is_in(ids))
        .exec()
        .await?;
    Ok(removed)
}

/// Ghép mỗi bài với các trường của phiên bản lúc gửi; một câu truy vấn cho cả trang.
pub(super) async fn load_definitions<D: Handle<Access = InTenant>>(
    db: &D,
    rows: Vec<SubmissionRow>,
) -> Result<Vec<Submission>, Error> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut forms: Vec<Uuid> = rows.iter().map(|row| row.form_id).collect();
    forms.sort();
    forms.dedup();
    let mut versions: Vec<i32> = rows.iter().map(|row| row.form_version).collect();
    versions.sort();
    versions.dedup();
    let mut definitions: HashMap<(Uuid, i32), Arc<Definition>> = HashMap::new();
    let found = db
        .find::<VersionRow>()
        .filter(VersionRow::FORM_ID.is_in(forms))
        .filter(VersionRow::VERSION.is_in(versions))
        .all()
        .await?;
    for row in found {
        let definition =
            Definition { fields: from_json(&row.fields)?, default_locale: row.default_locale };
        definitions.insert((row.form_id, row.version), Arc::new(definition));
    }
    let mut submissions = Vec::with_capacity(rows.len());
    for row in rows {
        // Form (cùng các phiên bản) vừa bị xoá giữa hai câu đọc: bài cũng đã xoá theo, coi như không có.
        let Some(definition) = definitions.get(&(row.form_id, row.form_version)) else { continue };
        submissions.push(Submission {
            answers: from_json(&row.answers)?,
            consents: from_json(&row.consents)?,
            definition: definition.clone(),
            row,
        });
    }
    Ok(submissions)
}
