//! Dữ liệu phần form giữ về một người, dùng chung cho lúc module bật và tắt (`people.rs`):
//!
//! - TÀI KHOẢN: form họ tạo, và bài họ gửi lúc đang đăng nhập.
//! - Email hay số điện thoại của người không có tài khoản: mọi bài có nó trong câu trả lời (cả spam), và form gửi thư báo tới email đó.
//!   Bài có thể do người KHÁC gửi và chỉ nhắc tới họ (form giới thiệu bạn bè): bản xuất nêu `matched_fields` để người xử lý yêu cầu che
//!   phần của người gửi trước khi trả; xoá thì xoá cả bài.
//!
//! Khác lệnh theo email ở `inbox.rs`: ở đây là cả khách, do module `privacy` gọi khi xử lý yêu cầu của chủ thể.

use autoxide_kernel::db::{Cond, Handle, InTenant, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::{PeoplePage, Subject};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::forms::answers::Answers;
use crate::forms::entity::{FormRow, SubmissionPhoneRow, SubmissionRow, from_json, to_json};
use crate::forms::inbox::{BATCH, delete_rows, of_email, of_phone};
use crate::forms::submit::phone_rows;
use crate::people::PersonPart;
use crate::row_version::next_version;

pub(crate) struct FormsPerson;

#[autoxide_kernel::async_trait]
impl PersonPart for FormsPerson {
    fn name(&self) -> &'static str {
        "forms"
    }

    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read_latest();
        let forms = read
            .find::<FormRow>()
            .filter(FormRow::CREATED_BY.eq(Some(user_id)))
            .order_asc(FormRow::ID)
            .all()
            .await?;
        let submissions = export_submissions(tenant, &Owner::Account(user_id)).await?;
        Ok(json!({
            "forms_created": forms
                .iter()
                .map(|form| json!({"key": form.key, "name": form.name, "created_at": form.created_at}))
                .collect::<Vec<_>>(),
            "submissions": submissions,
        }))
    }

    async fn forget(&self, tenant: &TenantContext, user_id: Uuid) -> Result<(), Error> {
        let removed = delete_submissions(tenant, &Owner::Account(user_id)).await?;
        // Form là của website, không phải của người tạo: giữ form, chỉ bỏ tên người tạo.
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<FormRow>()
            .set(FormRow::CREATED_BY, None::<Uuid>)
            .filter(FormRow::CREATED_BY.eq(Some(user_id)))
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(removed, "form submissions of a deleted account deleted");
        Ok(())
    }

    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        Ok(page.merge([
            page.read(read.find::<SubmissionRow>(), SubmissionRow::USER_ID).await?,
            page.read(read.find::<FormRow>(), FormRow::CREATED_BY).await?,
        ]))
    }

    async fn export_subject(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<Value, Error> {
        let Some(owner) = Owner::of(subject) else { return Ok(Value::Null) };
        read_old_phones(tenant, &owner).await?;
        let submissions = export_submissions(tenant, &owner).await?;
        let notified = notifying(tenant, &owner).await?;
        if submissions.is_empty() && notified.is_empty() {
            return Ok(Value::Null);
        }
        Ok(json!({
            "submissions": submissions,
            "receives_notifications_of": notified
                .iter()
                .map(|(form, _)| json!({"key": form.key, "name": form.name}))
                .collect::<Vec<_>>(),
        }))
    }

    async fn forget_subject(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        let Some(owner) = Owner::of(subject) else { return Ok(()) };
        read_old_phones(tenant, &owner).await?;
        let removed = delete_submissions(tenant, &owner).await?;
        // Đọc lại từng form trong transaction: người quản trị có thể vừa sửa danh sách.
        for (form, _) in notifying(tenant, &owner).await? {
            let (id, owner) = (form.id, &owner);
            tenant.db().write_with_retry(move || stop_notifying(tenant, id, owner)).await?;
        }
        // Không ghi địa chỉ hay số vào log.
        tracing::info!(removed, "form submissions of a data subject deleted");
        Ok(())
    }
}

/// Các bài gửi là của ai.
enum Owner<'a> {
    Account(Uuid),
    Email(&'a str),
    Phone(&'a str),
}

impl<'a> Owner<'a> {
    /// `None`: loại chủ thể mà phần form không giữ.
    fn of(subject: &'a Subject) -> Option<Self> {
        match subject {
            Subject::Email(email) => Some(Owner::Email(email)),
            Subject::Phone(phone) => Some(Owner::Phone(phone)),
            _ => None,
        }
    }

    fn submissions<D: Handle<Access = InTenant>>(&self, db: &D) -> Cond<SubmissionRow> {
        match self {
            Owner::Account(user) => SubmissionRow::USER_ID.eq(Some(*user)),
            Owner::Email(email) => SubmissionRow::ID.in_sub(of_email(db, (*email).to_owned())),
            Owner::Phone(phone) => SubmissionRow::ID.in_sub(of_phone(db, (*phone).to_owned())),
        }
    }
}

/// Khoá các câu trả lời mang đúng địa chỉ hay số của `owner`.
fn matched_fields(owner: &Owner<'_>, answers: &Answers) -> Vec<String> {
    let is_theirs = |text: &str| match owner {
        Owner::Account(_) => false,
        Owner::Email(email) => modules_common::contact::normalized(text).as_deref() == Some(*email),
        Owner::Phone(phone) => {
            modules_common::contact::normalized_phone(text).as_deref() == Some(*phone)
        }
    };
    let theirs = answers.iter().filter(|(_, value)| value.as_str().is_some_and(is_theirs));
    theirs.map(|(key, _)| key.clone()).collect()
}

/// Bài nhận trước khi có bảng tra theo số điện thoại chỉ có một dòng trống (`m0005`): đọc số trong câu trả lời, từng lượt một transaction
/// ngắn. Làm khi có yêu cầu theo số điện thoại đầu tiên; các lần sau không còn dòng trống nào.
async fn read_old_phones(tenant: &TenantContext, owner: &Owner<'_>) -> Result<(), Error> {
    if !matches!(owner, Owner::Phone(_)) {
        return Ok(());
    }
    while tenant.db().write_with_retry(|| read_phone_batch(tenant)).await? {}
    Ok(())
}

/// `false`: không còn dòng trống.
async fn read_phone_batch(tenant: &TenantContext) -> Result<bool, Error> {
    let transaction = tenant.db().begin_write().await?;
    let unread: Vec<(Uuid,)> = transaction
        .find::<SubmissionPhoneRow>()
        .filter(SubmissionPhoneRow::PHONE.eq(String::new()))
        .select((SubmissionPhoneRow::SUBMISSION_ID,))
        .order_asc(SubmissionPhoneRow::ID)
        .limit(BATCH)
        .all()
        .await?;
    if unread.is_empty() {
        transaction.rollback().await?;
        return Ok(false);
    }
    let ids: Vec<Uuid> = unread.into_iter().map(|(id,)| id).collect();
    // Giữ bài tới hết transaction: bài đang bị xoá thì chờ, không để lại số điện thoại của một bài không còn.
    let submissions = transaction
        .find::<SubmissionRow>()
        .filter(SubmissionRow::ID.is_in(ids.iter().copied()))
        .order_asc(SubmissionRow::ID)
        .for_share()
        .all()
        .await?;
    let mut found = Vec::new();
    for row in &submissions {
        found.extend(phone_rows(row, &from_json(&row.answers)?));
    }
    transaction
        .delete::<SubmissionPhoneRow>()
        .filter(SubmissionPhoneRow::PHONE.eq(String::new()))
        .filter(SubmissionPhoneRow::SUBMISSION_ID.is_in(ids))
        .exec()
        .await?;
    if !found.is_empty() {
        // Hai yêu cầu cùng lúc đọc cùng một lượt: dòng đã có thì thôi.
        transaction
            .insert_many(found)
            .on_conflict_do_nothing([
                SubmissionPhoneRow::TENANT_ID.key(),
                SubmissionPhoneRow::PHONE.key(),
                SubmissionPhoneRow::SUBMISSION_ID.key(),
            ])
            .exec()
            .await?;
    }
    transaction.commit().await?;
    Ok(true)
}

async fn export_submissions(
    tenant: &TenantContext,
    owner: &Owner<'_>,
) -> Result<Vec<Value>, Error> {
    let read = tenant.db().read_latest();
    let mut submissions = Vec::new();
    let mut after = Uuid::nil();
    loop {
        let rows = read
            .find::<SubmissionRow>()
            .filter(owner.submissions(&read))
            .filter(SubmissionRow::ID.gt(after))
            .order_asc(SubmissionRow::ID)
            .limit(BATCH)
            .all()
            .await?;
        let Some(last) = rows.last() else { return Ok(submissions) };
        after = last.id;
        for row in rows {
            let answers: Answers = from_json(&row.answers)?;
            submissions.push(json!({
                "sent_at": row.created_at,
                "form_id": row.form_id,
                "matched_fields": matched_fields(owner, &answers),
                "answers": answers,
                "consents": from_json::<Value>(&row.consents)?,
                "page_url": row.page_url,
                "deleted_after": row.expires_at,
            }));
        }
    }
}

/// Xoá hẳn mọi bài của `owner`, từng lượt một transaction ngắn; dừng giữa chừng thì gọi lại xoá nốt.
async fn delete_submissions(tenant: &TenantContext, owner: &Owner<'_>) -> Result<u64, Error> {
    let mut removed = 0;
    loop {
        let batch = tenant.db().write_with_retry(move || delete_batch(tenant, owner)).await?;
        if batch == 0 {
            return Ok(removed);
        }
        removed += batch;
    }
}

async fn delete_batch(tenant: &TenantContext, owner: &Owner<'_>) -> Result<u64, Error> {
    let transaction = tenant.db().begin_write().await?;
    let ids: Vec<(Uuid,)> = transaction
        .find::<SubmissionRow>()
        .filter(owner.submissions(&transaction))
        .select((SubmissionRow::ID,))
        .order_asc(SubmissionRow::ID)
        .limit(BATCH)
        .all()
        .await?;
    if ids.is_empty() {
        transaction.rollback().await?;
        return Ok(0);
    }
    let removed = delete_rows(&transaction, ids.into_iter().map(|(id,)| id).collect()).await?;
    transaction.commit().await?;
    Ok(removed)
}

/// Form gửi thư báo tới email của `owner`, kèm những người nhận còn lại nếu bỏ địa chỉ đó.
async fn notifying(
    tenant: &TenantContext,
    owner: &Owner<'_>,
) -> Result<Vec<(FormRow, Vec<String>)>, Error> {
    let Owner::Email(email) = owner else { return Ok(Vec::new()) };
    let forms = tenant
        .db()
        .read_latest()
        .find::<FormRow>()
        .filter(FormRow::NOTIFY_EMAILS.contains_verbatim(email))
        .order_asc(FormRow::ID)
        .all()
        .await?;
    let mut found = Vec::new();
    for form in forms {
        // Câu lọc ở trên khớp cả khi địa chỉ chỉ là một phần của địa chỉ khác: so lại từng cái.
        if let Some(rest) = without(&form, email)? {
            found.push((form, rest));
        }
    }
    Ok(found)
}

/// Người nhận thư báo của `form` trừ `email`; `None` khi `email` không có trong đó.
fn without(form: &FormRow, email: &str) -> Result<Option<Vec<String>>, Error> {
    let mut emails: Vec<String> = from_json(&form.notify_emails)?;
    let before = emails.len();
    emails.retain(|one| modules_common::contact::normalized(one).as_deref() != Some(email));
    Ok((emails.len() < before).then_some(emails))
}

async fn stop_notifying(tenant: &TenantContext, id: Uuid, owner: &Owner<'_>) -> Result<(), Error> {
    let Owner::Email(email) = owner else { return Ok(()) };
    let transaction = tenant.db().begin_write().await?;
    let form = transaction.find::<FormRow>().filter(FormRow::ID.eq(id)).for_update().one().await?;
    let Some(form) = form else { return transaction.rollback().await };
    let Some(rest) = without(&form, email)? else { return transaction.rollback().await };
    transaction
        .update::<FormRow>()
        .set(FormRow::NOTIFY_EMAILS, to_json(&rest)?)
        .set(FormRow::UPDATED_AT, next_version(form.updated_at))
        .filter(FormRow::ID.eq(id))
        .exec()
        .await?;
    transaction.commit().await
}
