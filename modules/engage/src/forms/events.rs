//! Event của phần form, ghi CÙNG transaction với thay đổi. `audit` lưu lại, `webhooks` gửi đi — nên chỉ mang ID, khoá form,
//! trạng thái: không bao giờ mang câu trả lời hay email. Địa chỉ mạng của người gửi do kernel tự gắn vào event (nhật ký).

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

use crate::forms::entity::{FormRow, SubmissionRow};

/// A form, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FormSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub key: String,
    pub name: String,
    /// `open` or `closed`.
    pub status: String,
    /// Version of its fields.
    pub version: i32,
    pub retention_days: i32,
}

impl From<&FormRow> for FormSnapshot {
    fn from(row: &FormRow) -> Self {
        FormSnapshot {
            id: row.id,
            org_id: row.org_id,
            key: row.key.clone(),
            name: row.name.clone(),
            status: row.status.clone(),
            version: row.version,
            retention_days: row.retention_days,
        }
    }
}

/// A submission, as events tell it: never its answers. Read them through the API.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubmissionSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub form_id: Uuid,
    /// `new`, `read`, `archived` or `spam`.
    pub status: String,
}

impl From<&SubmissionRow> for SubmissionSnapshot {
    fn from(row: &SubmissionRow) -> Self {
        SubmissionSnapshot {
            id: row.id,
            org_id: row.org_id,
            form_id: row.form_id,
            status: row.status.clone(),
        }
    }
}

/// Payload of `engage.form_created`: `after` is the new form.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FormCreated(pub Change<FormSnapshot>);

impl Event for FormCreated {
    const NAME: &'static str = "engage.form_created";
}

/// Payload of `engage.form_updated`: the form `before` and `after` the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FormUpdated(pub Change<FormSnapshot>);

impl Event for FormUpdated {
    const NAME: &'static str = "engage.form_updated";
}

/// Payload of `engage.form_deleted`: `before` is the deleted form.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FormDeleted(pub Change<FormSnapshot>);

impl Event for FormDeleted {
    const NAME: &'static str = "engage.form_deleted";
}

/// Payload of `engage.form_submission_received`: `after` is the new submission. Submissions held as spam send no event.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubmissionReceived(pub Change<SubmissionSnapshot>);

impl Event for SubmissionReceived {
    const NAME: &'static str = "engage.form_submission_received";
}

/// Payload of `engage.form_submission_updated`: the submission `before` and `after` its status changed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubmissionUpdated(pub Change<SubmissionSnapshot>);

impl Event for SubmissionUpdated {
    const NAME: &'static str = "engage.form_submission_updated";
}

/// Payload of `engage.form_submission_deleted`: `before` is the deleted submission.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubmissionDeleted(pub Change<SubmissionSnapshot>);

impl Event for SubmissionDeleted {
    const NAME: &'static str = "engage.form_submission_deleted";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<FormCreated>("A website form was created.").about_unit(),
        EventInfo::of::<FormUpdated>("A website form was changed, opened or closed.").about_unit(),
        EventInfo::of::<FormDeleted>("A website form was deleted with everything sent through it.")
            .about_unit(),
        EventInfo::of::<SubmissionReceived>("A visitor sent a website form.").about_unit(),
        EventInfo::of::<SubmissionUpdated>(
            "A form submission was marked as new, read, archived or spam.",
        )
        .about_unit(),
        EventInfo::of::<SubmissionDeleted>(
            "A person deleted a form submission. Submissions deleted at the end of their retention time, or together \
             with their form, send no event of their own.",
        )
        .about_unit(),
    ]
}

/// Subject của event về form `id`.
pub(crate) fn form_subject(id: Uuid) -> Option<String> {
    Some(format!("engage.form:{id}"))
}

/// Subject của event về bài gửi `id`.
pub(crate) fn submission_subject(id: Uuid) -> Option<String> {
    Some(format!("engage.form_submission:{id}"))
}
