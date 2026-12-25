//! Quản trị form: tạo, đọc, sửa, đóng / mở, xoá. REST và MCP cùng gọi các hàm ở đây. Nhận bài ở `submit.rs`, hộp thư ở
//! `inbox.rs`.
//!
//! Sửa trường (hay ngôn ngữ gốc) sinh phiên bản mới của form; mỗi phiên bản lưu riêng nên bài cũ luôn hiện đúng nhãn và
//! đúng chữ đồng ý lúc gửi.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{ActorKind, Principal, ScopedPermission};
use autoxide_kernel::antispam::{Limits, SpamGuard};
use autoxide_kernel::db::{Col, Handle, InTenant, Queries as _, TenantKey, TenantTx, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::i18n::Translations;
use autoxide_kernel::job::{EnqueueOptions, JobQueue};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::privacy::SensitiveReads;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::find::search_text;
use crate::forms::entity::{
    FormRow, SubmissionEmailRow, SubmissionPhoneRow, SubmissionRow, VersionRow, from_json, to_json,
};
use crate::forms::events::{FormCreated, FormDeleted, FormUpdated, form_subject};
use crate::forms::fields::{Field, check_fields};
use crate::forms::inbox::{BATCH, delete_rows};
use crate::forms::retention::ApplyRetention;
use crate::forms::rules::{
    CLOSED, OPEN, check_key, check_name, check_notify, check_origins, check_retention,
    check_status, form_not_found, key_taken,
};
use crate::forms::scope;
use crate::forms::texts::{Texts, check_locale, check_texts};
use crate::mail::SharedMailer;
use crate::permissions::{FORMS_DELETE, FORMS_MANAGE, FORMS_READ};
use crate::row_version::next_version;
use crate::switches::Switches;

const SUCCESS_MAX: usize = 1_000;

/// Form mới, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct NewForm {
    pub key: String,
    pub name: String,
    pub org_id: Option<Uuid>,
    pub default_locale: String,
    pub fields: Vec<Field>,
    pub allowed_origins: Vec<String>,
    pub notify_emails: Vec<String>,
    pub success_message: Texts,
    pub retention_days: i32,
}

/// Thay đổi một form: `None` giữ nguyên. Khoá không đổi được (website gọi form bằng khoá).
#[derive(Debug, Clone, Default)]
pub(crate) struct FormChanges {
    pub name: Option<String>,
    pub status: Option<String>,
    pub default_locale: Option<String>,
    pub fields: Option<Vec<Field>>,
    pub allowed_origins: Option<Vec<String>>,
    pub notify_emails: Option<Vec<String>>,
    pub success_message: Option<Texts>,
    pub retention_days: Option<i32>,
}

/// Một form với các cột JSON đã đọc ra.
#[derive(Debug, Clone)]
pub(crate) struct Form {
    pub row: FormRow,
    pub fields: Vec<Field>,
    pub allowed_origins: Vec<String>,
    pub notify_emails: Vec<String>,
    pub success_message: Texts,
}

impl Form {
    pub(crate) fn of(row: FormRow) -> Result<Self, Error> {
        Ok(Form {
            fields: from_json(&row.fields)?,
            allowed_origins: from_json(&row.allowed_origins)?,
            notify_emails: from_json(&row.notify_emails)?,
            success_message: from_json(&row.success_message)?,
            row,
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.row.status == OPEN
    }
}

/// Số bài gửi của một form theo trạng thái.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Counts {
    pub new: i64,
    pub read: i64,
    pub archived: i64,
    pub spam: i64,
}

/// Form như người gọi được thấy.
#[derive(Debug, Clone)]
pub(crate) struct FormView {
    pub form: Form,
    /// Người gọi không có `engage.forms.read` ở nút này (chỉ quản lý form) thì không thấy email báo và số bài.
    pub readable: Option<Counts>,
}

/// Service của phần form. Không giữ database: database thuộc khách của từng lần gọi. `pub(super)`: các phần của service ở
/// file khác (`submit.rs`, `inbox.rs`, `export.rs`) dùng chung các trường này.
pub(crate) struct FormService {
    pub(super) outbox: Outbox,
    pub(super) jobs: JobQueue,
    pub(super) switches: Switches,
    /// Token form, câu đố chống máy của core.
    pub(super) guard: Arc<SpamGuard>,
    /// Trần theo tài khoản / API key mà [`Self::guard`] áp.
    pub(super) guard_limits: Limits,
    pub(super) mailer: SharedMailer,
    pub(super) translations: Translations,
    /// Ghi nhật ký mỗi lần đọc câu trả lời (dữ liệu cá nhân có thể nhạy cảm): ai, lúc nào, bài nào.
    pub(super) reads: SensitiveReads,
}

impl FormService {
    pub(crate) async fn create_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewForm,
    ) -> Result<FormView, Error> {
        let mut problems = Vec::new();
        let key = check_key(&input.key, &mut problems);
        let name = check_name(&input.name, &mut problems);
        let default_locale = check_locale(&input.default_locale, "default_locale", &mut problems);
        let retention_days = check_retention(input.retention_days, &mut problems);
        let allowed_origins = check_origins(&input.allowed_origins, &mut problems);
        let notify_emails = check_notify(&input.notify_emails, &mut problems);
        let success_message = check_texts(
            &input.success_message,
            "success_message",
            SUCCESS_MAX,
            true,
            &mut problems,
        );
        // Ngôn ngữ gốc sai thì chưa kiểm được chữ của trường (lỗi "thiếu bản gốc" sẽ báo nhầm ở mọi trường).
        let fields = default_locale
            .as_deref()
            .map(|locale| check_fields(&input.fields, locale, &mut problems))
            .unwrap_or_default();
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let org = match input.org_id {
            Some(org) => org,
            None => {
                let db = tenant.db().read_latest();
                principal.default_unit(&db, &FORMS_MANAGE).await?.as_uuid()
            }
        };
        let now = Timestamp::now();
        let row = FormRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            search_text: search_text(&[&name, &key]),
            key,
            name,
            status: OPEN.to_owned(),
            default_locale: default_locale.unwrap_or_default(),
            version: 1,
            fields: to_json(&fields)?,
            allowed_origins: to_json(&allowed_origins)?,
            notify_emails: to_json(&notify_emails)?,
            success_message: to_json(&success_message)?,
            retention_days,
            created_by: Some(principal.user_id()),
            created_at: now,
            updated_at: now,
        };
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &FORMS_MANAGE, scope::target(org)).await?;
        if !notify_emails.is_empty() {
            // Thư báo mang câu trả lời: người không được đọc bài gửi thì không tự gửi chúng về hộp thư của mình được.
            principal.require_at(&transaction, &FORMS_READ, scope::target(org)).await?;
        }
        let inserted = transaction.insert(row.clone()).exec().await;
        inserted.map_err(|error| key_taken(error, &row.key))?;
        save_version(&transaction, tenant, &row).await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                form_subject(row.id),
                &FormCreated(Change::created((&row).into())),
            )
            .await?;
        let readable = scope::can_read(principal, &transaction, org).await?;
        transaction.commit().await?;
        tracing::info!(form_id = %row.id, key = %row.key, "form created");
        Ok(FormView { form: Form::of(row)?, readable: readable.then(Counts::default) })
    }

    /// Một trang form trong phạm vi `engage.forms.read` của người gọi, mới nhất trước.
    pub(crate) async fn list_forms(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<FormView>, Error> {
        let no_owner: Option<Col<FormRow, Uuid>> = None;
        let visible = principal.scope(&FORMS_READ, FormRow::ORG_ID, no_owner)?;
        let read = tenant.db().read();
        let rows = read.find::<FormRow>().filter(visible).page(FormRow::ID, page).await?;
        let ids: Vec<Uuid> = rows.data.iter().map(|row| row.id).collect();
        // Một câu đếm cho cả trang, không phải một câu mỗi form.
        let counts = count_submissions(&read, &ids).await?;
        let mut views = Vec::with_capacity(rows.data.len());
        for row in rows.data {
            let readable = Some(counts.get(&row.id).copied().unwrap_or_default());
            views.push(FormView { form: Form::of(row)?, readable });
        }
        Ok(Page { data: views, pagination: rows.pagination })
    }

    pub(crate) async fn get_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FormView, Error> {
        // Bản mới nhất: `ETag` của nó dẫn tới lệnh sửa.
        let read = tenant.db().read_latest();
        let row = read.find::<FormRow>().filter(FormRow::ID.eq(id)).one().await?;
        let row = row.ok_or_else(form_not_found)?;
        scope::read(principal, &read, &FORMS_READ, row.org_id, form_not_found).await?;
        let counts = count_submissions(&read, &[id]).await?;
        let readable = Some(counts.get(&id).copied().unwrap_or_default());
        Ok(FormView { form: Form::of(row)?, readable })
    }

    /// Sửa form. `expected`: phiên bản đọc được (`If-Match`).
    pub(crate) async fn update_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: FormChanges,
        expected: Option<Timestamp>,
    ) -> Result<FormView, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock_form(&transaction, principal, &FORMS_MANAGE, id, expected).await?;
        let current = Form::of(before.clone())?;
        // Xét theo việc CÓ gửi trường này, không theo giá trị có đổi: không thì người không được đọc dò ra được danh sách.
        let sets_emails = changes.notify_emails.is_some();
        let after = merge(&current, changes)?;
        let shorter = after.retention_days < before.retention_days;
        if shorter {
            allow_shorter_retention(principal, &transaction, before.org_id).await?;
        }
        if sets_emails {
            principal.require_at(&transaction, &FORMS_READ, scope::target(before.org_id)).await?;
        }
        transaction
            .update::<FormRow>()
            .set(FormRow::NAME, after.name.clone())
            .set(FormRow::SEARCH_TEXT, after.search_text.clone())
            .set(FormRow::STATUS, after.status.clone())
            .set(FormRow::DEFAULT_LOCALE, after.default_locale.clone())
            .set(FormRow::VERSION, after.version)
            .set(FormRow::FIELDS, after.fields.clone())
            .set(FormRow::ALLOWED_ORIGINS, after.allowed_origins.clone())
            .set(FormRow::NOTIFY_EMAILS, after.notify_emails.clone())
            .set(FormRow::SUCCESS_MESSAGE, after.success_message.clone())
            .set(FormRow::RETENTION_DAYS, after.retention_days)
            .set(FormRow::UPDATED_AT, after.updated_at)
            .filter(FormRow::ID.eq(id))
            .exec()
            .await?;
        if after.version != before.version {
            save_version(&transaction, tenant, &after).await?;
        }
        if shorter {
            // Bài cũ theo hạn mới: job đi từng đoạn, không giữ transaction này lâu theo số bài.
            let job = ApplyRetention { form_id: id };
            self.jobs.enqueue(&transaction, tenant, &job, EnqueueOptions::default()).await?;
        }
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                form_subject(id),
                &FormUpdated(Change::updated((&before).into(), (&after).into())),
            )
            .await?;
        let readable = if scope::can_read(principal, &transaction, after.org_id).await? {
            let counts = count_submissions(&transaction, &[id]).await?;
            Some(counts.get(&id).copied().unwrap_or_default())
        } else {
            None
        };
        transaction.commit().await?;
        tracing::info!(form_id = %id, version = after.version, "form changed");
        Ok(FormView { form: Form::of(after)?, readable })
    }

    /// Xoá hẳn form cùng mọi phiên bản và mọi bài gửi. Form nhiều bài thì đóng trước, xoá bài từng lượt ngắn, rồi mới xoá form:
    /// dừng giữa chừng thì form ở lại trạng thái đóng và gọi lại là xoá nốt.
    pub(crate) async fn delete_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let db = tenant.db();
        let run = move || self.delete_or_close(tenant, principal, id, expected);
        if db.write_with_retry(run).await? {
            return Ok(());
        }
        while db.write_with_retry(move || delete_some(tenant, id)).await? {}
        // Phần còn lại (kể cả bài vừa tới nếu có người mở lại form giữa chừng) xoá cùng form.
        let run = move || self.delete_whole(tenant, principal, id);
        db.write_with_retry(run).await
    }

    /// Form ít bài: xoá luôn, trả `true`. Nhiều bài: chỉ đóng form, trả `false`.
    async fn delete_or_close(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock_form(&transaction, principal, &FORMS_DELETE, id, expected).await?;
        let submissions = transaction
            .find::<SubmissionRow>()
            .filter(SubmissionRow::FORM_ID.eq(id))
            .count()
            .await?;
        if submissions <= BATCH as i64 {
            self.remove(transaction, tenant, principal, &before).await?;
            return Ok(true);
        }
        // Dừng giữa chừng thì bài đã xoá không có event riêng: để lại dấu vết ai bắt đầu xoá, và mỗi lượt xoá bao nhiêu.
        tracing::info!(form_id = %id, user_id = %principal.user_id(), submissions, "form deletion started");
        if before.status == CLOSED {
            transaction.rollback().await?;
            return Ok(false);
        }
        let after = FormRow {
            status: CLOSED.to_owned(),
            updated_at: next_version(before.updated_at),
            ..before.clone()
        };
        transaction
            .update::<FormRow>()
            .set(FormRow::STATUS, after.status.clone())
            .set(FormRow::UPDATED_AT, after.updated_at)
            .filter(FormRow::ID.eq(id))
            .exec()
            .await?;
        let event = FormUpdated(Change::updated((&before).into(), (&after).into()));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), form_subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(false)
    }

    async fn delete_whole(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let row = lock_form(&transaction, principal, &FORMS_DELETE, id, None).await?;
        self.remove(transaction, tenant, principal, &row).await
    }

    /// Xoá form đã khoá và mọi thứ của nó, rồi commit. Bài đang được gửi (giữ khoá đọc dòng form) đã xong trước khi khoá được
    /// form, nên không bài nào sót lại sau khi form mất.
    async fn remove(
        &self,
        transaction: TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        form: &FormRow,
    ) -> Result<(), Error> {
        let id = form.id;
        // Bài trước, email rồi số điện thoại sau: cùng thứ tự với mọi nơi xoá khác (`inbox::delete_rows`).
        let submissions = transaction
            .delete::<SubmissionRow>()
            .filter(SubmissionRow::FORM_ID.eq(id))
            .exec()
            .await?;
        transaction
            .delete::<SubmissionEmailRow>()
            .filter(SubmissionEmailRow::FORM_ID.eq(id))
            .exec()
            .await?;
        transaction
            .delete::<SubmissionPhoneRow>()
            .filter(SubmissionPhoneRow::FORM_ID.eq(id))
            .exec()
            .await?;
        transaction.delete::<VersionRow>().filter(VersionRow::FORM_ID.eq(id)).exec().await?;
        transaction.delete::<FormRow>().filter(FormRow::ID.eq(id)).exec().await?;
        let event = FormDeleted(Change::deleted(form.into()));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), form_subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(form_id = %id, submissions, "form deleted");
        Ok(())
    }
}

/// Xoá một lượt bài gửi của form; `false`: không còn bài nào.
async fn delete_some(tenant: &TenantContext, form: Uuid) -> Result<bool, Error> {
    let transaction = tenant.db().begin_write().await?;
    let ids: Vec<(Uuid,)> = transaction
        .find::<SubmissionRow>()
        .filter(SubmissionRow::FORM_ID.eq(form))
        .select((SubmissionRow::ID,))
        .order_asc(SubmissionRow::ID)
        .limit(BATCH)
        .all()
        .await?;
    if ids.is_empty() {
        transaction.rollback().await?;
        return Ok(false);
    }
    let removed = delete_rows(&transaction, ids.into_iter().map(|(id,)| id).collect()).await?;
    transaction.commit().await?;
    tracing::info!(form_id = %form, removed, "submissions of a form being deleted removed");
    Ok(true)
}

/// Form `id` đọc và khoá trong transaction ghi, đã kiểm quyền rồi mới kiểm phiên bản.
async fn lock_form(
    transaction: &TenantTx,
    principal: &Principal,
    permission: &ScopedPermission,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<FormRow, Error> {
    // `for_update`: hai người sửa cùng lúc chạy nối tiếp (PostgreSQL khoá dòng; SQLite chỉ có một bên ghi).
    let row = transaction.find::<FormRow>().for_update().filter(FormRow::ID.eq(id)).one().await?;
    let row = row.ok_or_else(form_not_found)?;
    scope::write(principal, transaction, permission, row.org_id, form_not_found).await?;
    if expected.is_some_and(|expected| expected != row.updated_at) {
        return Err(version::changed());
    }
    Ok(row)
}

/// Rút ngắn hạn lưu là xoá hẳn bài cũ, chỉ chậm hơn một chút: cần thêm quyền `engage.forms.delete` (kernel đòi xác nhận lại),
/// và phải do người làm — agent xoá form hay bài gửi thì chờ người duyệt, không được đi vòng qua đây.
async fn allow_shorter_retention(
    principal: &Principal,
    transaction: &TenantTx,
    org: Uuid,
) -> Result<(), Error> {
    principal.require_write_at(transaction, &FORMS_DELETE, scope::target(org)).await?;
    if modules_common::caller::kind(principal) == ActorKind::Agent {
        return Err(Error::forbidden(
            "engage.form_retention_needs_person",
            "Keeping submissions for a shorter time deletes the older ones for good, so a person must do it.",
        ));
    }
    Ok(())
}

/// Áp thay đổi vào form và kiểm lại cả form: đổi ngôn ngữ gốc mà không gửi trường thì các trường cũ vẫn phải đủ chữ.
fn merge(current: &Form, changes: FormChanges) -> Result<FormRow, Error> {
    let before = &current.row;
    let mut problems = Vec::new();
    let name = match &changes.name {
        Some(name) => check_name(name, &mut problems),
        None => before.name.clone(),
    };
    let status = match &changes.status {
        Some(status) => check_status(status, &mut problems),
        None => before.status.clone(),
    };
    let locale = match &changes.default_locale {
        Some(locale) => check_locale(locale, "default_locale", &mut problems),
        None => Some(before.default_locale.clone()),
    };
    let retention_days = match changes.retention_days {
        Some(days) => check_retention(days, &mut problems),
        None => before.retention_days,
    };
    let origins = match &changes.allowed_origins {
        Some(origins) => to_json(&check_origins(origins, &mut problems))?,
        None => before.allowed_origins.clone(),
    };
    let emails = match &changes.notify_emails {
        Some(emails) => to_json(&check_notify(emails, &mut problems))?,
        None => before.notify_emails.clone(),
    };
    let success = match &changes.success_message {
        Some(texts) => {
            to_json(&check_texts(texts, "success_message", SUCCESS_MAX, true, &mut problems))?
        }
        None => before.success_message.clone(),
    };
    let locale_changed = locale.as_ref().is_some_and(|locale| *locale != before.default_locale);
    let fields = match &locale {
        Some(locale) if changes.fields.is_some() || locale_changed => {
            let fields = changes.fields.as_ref().unwrap_or(&current.fields);
            to_json(&check_fields(fields, locale, &mut problems))?
        }
        _ => before.fields.clone(),
    };
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    // Gửi lại đúng các trường đang có thì không sinh phiên bản mới. Hạn lưu cũng thuộc phiên bản: người gửi được báo hạn đó,
    // trang còn giữ form cũ mà gửi thì phải tải lại.
    let new_version =
        locale_changed || fields != before.fields || retention_days != before.retention_days;
    Ok(FormRow {
        search_text: search_text(&[&name, &before.key]),
        name,
        status,
        default_locale: locale.unwrap_or_default(),
        version: before.version + i32::from(new_version),
        fields,
        allowed_origins: origins,
        notify_emails: emails,
        success_message: success,
        retention_days,
        updated_at: next_version(before.updated_at),
        ..before.clone()
    })
}

/// Lưu các trường của phiên bản hiện tại.
async fn save_version(
    transaction: &TenantTx,
    tenant: &TenantContext,
    form: &FormRow,
) -> Result<(), Error> {
    let row = VersionRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: form.org_id,
        form_id: form.id,
        version: form.version,
        default_locale: form.default_locale.clone(),
        fields: form.fields.clone(),
        created_at: form.updated_at,
    };
    transaction.insert(row).exec().await.map(drop)
}

/// Số bài gửi theo trạng thái của các form `ids`, một câu truy vấn.
async fn count_submissions<D: Handle<Access = InTenant>>(
    db: &D,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Counts>, Error> {
    use crate::forms::inbox::{ARCHIVED, NEW, READ, SPAM};
    let mut counts: HashMap<Uuid, Counts> = HashMap::new();
    if ids.is_empty() {
        return Ok(counts);
    }
    let rows: Vec<(Uuid, String, i64)> = db
        .find::<SubmissionRow>()
        .filter(SubmissionRow::FORM_ID.is_in(ids.iter().copied()))
        .select((SubmissionRow::FORM_ID, SubmissionRow::STATUS, count()))
        .group_by(SubmissionRow::FORM_ID)
        .group_by(SubmissionRow::STATUS)
        .all()
        .await?;
    for (form, status, number) in rows {
        let counts = counts.entry(form).or_default();
        match status.as_str() {
            NEW => counts.new = number,
            READ => counts.read = number,
            ARCHIVED => counts.archived = number,
            SPAM => counts.spam = number,
            _ => {}
        }
    }
    Ok(counts)
}
