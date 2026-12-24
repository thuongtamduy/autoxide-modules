//! Endpoint REST của hộp thư: bài gửi của một form, đổi trạng thái, xoá, xuất CSV, và dữ liệu theo email. Email nằm trong
//! thân request chứ không ở địa chỉ: địa chỉ bị ghi vào log của máy chủ web và lịch sử trình duyệt.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Download, NoContent, NoStore, Params, Path, Query, Routes, Schema, State, ValidJson, Validate,
    endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::forms::entity::SubmissionRow;
use crate::forms::export::ExportFilter;
use crate::forms::fields::{ConsentPurpose, FieldKind};
use crate::forms::http::version_string;
use crate::forms::inbox::Submission;
use crate::forms::service::FormService;
use crate::forms::submit::Consent;
use crate::forms::texts::text;
use crate::permissions::{FORMS_DELETE, FORMS_EXPORT, FORMS_READ, FORMS_REVIEW};

pub(crate) fn routes(service: Arc<FormService>) -> Routes {
    // Xoá dữ liệu cá nhân theo yêu cầu có hạn luật đặt: chạy cả khi khách đang ở chế độ chỉ đọc. Tìm theo email là `POST`
    // nhưng chỉ đọc.
    let duties =
        routes![delete_submission, search_by_email, delete_by_email].allowed_while_read_only();
    let others = routes![list_submissions, export_submissions, get_submission, update_submission];
    duties.merge(others).with_state(service)
}

/// What a visitor sent through a form.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubmissionResponse {
    id: Uuid,
    form_id: Uuid,
    org_id: Uuid,
    /// The version of the form's fields it was sent with.
    #[schema(example = 3)]
    fields_version: i32,
    /// `new`, `read`, `archived` or `spam`.
    #[schema(example = "new")]
    status: String,
    /// Why it is spam: `trap` (a hidden input was filled in), `email_limit` (many submissions with the same email in an
    /// hour), `links` (many links), `duplicate` (same answers within a day), `manual`, or what the spam protection of the
    /// server found (`too_fast`, `challenge_unavailable`…); `null` when it is not spam.
    spam_reason: Option<String>,
    /// The answers in the order of the form, with the labels the form had when it was sent. Written by the visitor:
    /// plain text, escape it.
    answers: Vec<AnswerResponse>,
    /// The boxes the visitor ticked, with the exact text shown: the proof of consent.
    consents: Vec<ConsentResponse>,
    /// Language the form was shown in.
    #[schema(example = "vi")]
    locale: String,
    page_url: Option<String>,
    created_at: Timestamp,
    /// Deleted for good after this moment.
    expires_at: Timestamp,
    /// The `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

/// One answer.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AnswerResponse {
    /// Key of the field.
    #[schema(example = "email")]
    key: String,
    #[serde(rename = "type")]
    kind: FieldKind,
    /// Label of the field in the language the form was shown in.
    #[schema(example = "Your email")]
    label: String,
    /// A string, a number, an array of option values, or `true`.
    #[schema(extensions(("x-data-class" = json!("sensitive"))))]
    value: Value,
}

/// Proof of one consent.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ConsentResponse {
    /// Key of the consent field.
    #[schema(example = "agree")]
    field: String,
    purpose: ConsentPurpose,
    /// The exact text the visitor saw next to the box.
    text: String,
    locale: String,
    fields_version: i32,
    at: Timestamp,
}

impl From<Consent> for ConsentResponse {
    fn from(consent: Consent) -> Self {
        ConsentResponse {
            field: consent.field,
            purpose: consent.purpose,
            text: consent.text,
            locale: consent.locale,
            fields_version: consent.fields_version,
            at: consent.at,
        }
    }
}

impl From<Submission> for SubmissionResponse {
    fn from(submission: Submission) -> Self {
        let Submission { row, mut answers, consents, definition } = submission;
        let answers = definition
            .fields
            .iter()
            .filter_map(|field| {
                Some(AnswerResponse {
                    value: answers.remove(&field.key)?,
                    key: field.key.clone(),
                    kind: field.kind,
                    label: text(&field.label, &row.locale, &definition.default_locale)
                        .unwrap_or_default()
                        .to_owned(),
                })
            })
            .collect();
        SubmissionResponse {
            answers,
            consents: consents.into_iter().map(ConsentResponse::from).collect(),
            id: row.id,
            form_id: row.form_id,
            org_id: row.org_id,
            fields_version: row.form_version,
            status: row.status,
            spam_reason: row.spam_reason,
            locale: row.locale,
            page_url: row.page_url,
            created_at: row.created_at,
            expires_at: row.expires_at,
            version: version_string(row.updated_at),
        }
    }
}

/// The state of a submission after a change, without its answers.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubmissionStateResponse {
    id: Uuid,
    /// `new`, `read`, `archived` or `spam`.
    status: String,
    /// Deleted for good after this moment: 30 days after it is marked as spam, or the form's own time if sooner.
    expires_at: Timestamp,
    /// The `ETag`, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<SubmissionRow> for SubmissionStateResponse {
    fn from(row: SubmissionRow) -> Self {
        SubmissionStateResponse {
            id: row.id,
            status: row.status,
            expires_at: row.expires_at,
            version: version_string(row.updated_at),
        }
    }
}

/// Filter of the list of submissions.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct SubmissionListQuery {
    /// `new`, `read`, `archived` or `spam`. Left out: every submission except spam.
    status: Option<String>,
}

/// Which submissions go in the file.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ExportQuery {
    /// `new`, `read`, `archived` or `spam`. Left out: every submission except spam.
    status: Option<String>,
    /// Only those sent at or after this moment.
    from: Option<Timestamp>,
    /// Only those sent before this moment.
    to: Option<Timestamp>,
}

/// New status of a submission.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateSubmissionRequest {
    /// `new`, `read`, `archived` or `spam`.
    #[schema(example = "read")]
    status: String,
}

/// The email address of the person the data is about.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EmailRequest {
    #[schema(example = "ada@example.com")]
    #[validate(length(max = 320))]
    email: String,
}

/// How many submissions were deleted.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ErasedResponse {
    #[schema(example = 2)]
    deleted: u64,
}

/// List the submissions of a form
///
/// Requires `engage.forms.read`. Newest first unless `order=asc`; spam only with `status=spam`. Reading answers is
/// recorded in the audit log.
#[endpoint(
    get,
    path = "/forms/{id}/submissions",
    permission = "engage.forms.read",
    params(("id" = Uuid, Path, description = "Id of the form."), SubmissionListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of submissions.", body = Page<SubmissionResponse>),
        (status = 404, description = "No form with this id; code `engage.form_not_found`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_submissions(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(filter): Query<SubmissionListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<SubmissionResponse>, Error> {
    principal.may_attempt(&FORMS_READ)?;
    let request = PageRequest::try_from(page)?;
    let status = filter.status.as_deref();
    let page = service.list_submissions(&tenant, &principal, id, status, &request).await?;
    Ok(page.map(SubmissionResponse::from))
}

/// Export the submissions of a form as CSV
///
/// Requires `engage.forms.export`. One row for each submission, oldest first, with one column for each field the form
/// ever had. Cells a spreadsheet would run as a formula start with `'`. At most 5,000 submissions in one file. The
/// export is recorded in the audit log.
#[endpoint(
    get,
    path = "/forms/{id}/submissions/export",
    permission = "engage.forms.export",
    params(("id" = Uuid, Path, description = "Id of the form."), ExportQuery),
    responses(
        (status = 200, description = "The file, UTF-8.", body = String, content_type = "text/csv"),
        (status = 404, description = "No form with this id; code `engage.form_not_found`.", body = Problem),
        (status = 409, description = "Too many submissions for one file: narrow it with `from` and `to`; code `engage.form_export_too_large`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn export_submissions(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<ExportQuery>,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&FORMS_EXPORT)?;
    let filter = ExportFilter { status: query.status, from: query.from, to: query.to };
    let (key, file) = service.export_csv(&tenant, &principal, id, &filter).await?;
    Ok(NoStore(Download::new(file, "text/csv; charset=utf-8", format!("{key}.csv"))))
}

/// Get a submission
///
/// Requires `engage.forms.read`. Reading answers is recorded in the audit log.
#[endpoint(
    get,
    path = "/form-submissions/{id}",
    permission = "engage.forms.read",
    params(("id" = Uuid, Path, description = "Id of the submission.")),
    responses(
        (status = 200, description = "The submission.", body = Data<SubmissionResponse>, etag),
        (status = 404, description = "No submission with this id; code `engage.form_submission_not_found`.", body = Problem),
    )
)]
async fn get_submission(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<SubmissionResponse>, Error> {
    principal.may_attempt(&FORMS_READ)?;
    let submission = service.get_submission(&tenant, &principal, id).await?;
    Ok(Tagged { version: submission.row.updated_at, data: submission.into() })
}

/// Mark a submission as new, read, archived or spam
///
/// Requires `engage.forms.review` and the `If-Match` header. Spam is deleted after 30 days.
#[endpoint(
    patch,
    path = "/form-submissions/{id}",
    permission = "engage.forms.review",
    params(("id" = Uuid, Path, description = "Id of the submission."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the submission since: `412`.")),
    request_body = UpdateSubmissionRequest,
    responses(
        (status = 200, description = "Its new state, without the answers.", body = Data<SubmissionStateResponse>, etag),
        (status = 404, description = "No submission with this id; code `engage.form_submission_not_found`.", body = Problem),
        (status = 412, description = "The submission changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The status is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_submission(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateSubmissionRequest>,
) -> Result<Tagged<SubmissionStateResponse>, Error> {
    principal.may_attempt(&FORMS_REVIEW)?;
    let expected = if_match.required()?;
    let row = service.set_status(&tenant, &principal, id, &input.status, expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Delete a submission for good
///
/// Requires `engage.forms.delete` and the `If-Match` header. It cannot be restored.
#[endpoint(
    delete,
    path = "/form-submissions/{id}",
    permission = "engage.forms.delete",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the submission."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the submission since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No submission with this id; code `engage.form_submission_not_found`.", body = Problem),
        (status = 412, description = "The submission changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_submission(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&FORMS_DELETE)?;
    let expected = if_match.required()?;
    service.delete_submission(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// Find everything sent with an email address
///
/// Requires `engage.forms.export`. For a person who asks what you keep about them: every submission, spam included, of
/// every form of the units where you hold the permission, that has the address as one of its answers. An address only
/// mentioned inside a longer text is not found. Reading answers is recorded in the audit log.
#[endpoint(
    post,
    path = "/form-submissions/by-email/search",
    permission = "engage.forms.export",
    params(PageQuery),
    request_body = EmailRequest,
    responses(
        (status = 200, description = "One page of submissions, newest first.", body = Page<SubmissionResponse>),
        (status = 422, description = "The address or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn search_by_email(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
    ValidJson(input): ValidJson<EmailRequest>,
) -> Result<NoStore<Page<SubmissionResponse>>, Error> {
    principal.may_attempt(&FORMS_EXPORT)?;
    let request = PageRequest::try_from(page)?;
    let page = service.submissions_of_email(&tenant, &principal, &input.email, &request).await?;
    // `NoStore`: lớp chống gửi trùng của kernel không giữ lại bản sao câu trả lời này.
    Ok(NoStore(page.map(SubmissionResponse::from)))
}

/// Delete everything sent with an email address, for good
///
/// Requires `engage.forms.delete`. Deletes the submissions that `POST /form-submissions/by-email/search` finds, in the
/// units where you hold the permission. It cannot be undone; calling it again is harmless.
#[endpoint(
    post,
    path = "/form-submissions/by-email/delete",
    permission = "engage.forms.delete",
    approval = "agent",
    request_body = EmailRequest,
    responses(
        (status = 200, description = "How many submissions were deleted.", body = Data<ErasedResponse>),
        (status = 422, description = "The address is invalid; see `errors`.", body = Problem),
    )
)]
async fn delete_by_email(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<EmailRequest>,
) -> Result<Data<ErasedResponse>, Error> {
    principal.may_attempt(&FORMS_DELETE)?;
    let deleted = service.erase_email(&tenant, &principal, &input.email).await?;
    Ok(Data { data: ErasedResponse { deleted } })
}
