//! Endpoint REST quản trị form, dưới `/api/v1/engage/forms`. Handler: lấy dữ liệu vào → kiểm permission → gọi service →
//! trả envelope. Hộp thư ở `http_inbox.rs`, endpoint công khai ở `http_public.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::forms::fields::Field;
use crate::forms::rules::RETENTION_DEFAULT_DAYS;
use crate::forms::service::{Counts, FormChanges, FormService, FormView, NewForm};
use crate::forms::texts::Texts;
use crate::permissions::{FORMS_DELETE, FORMS_MANAGE, FORMS_READ};

pub(crate) fn routes(service: Arc<FormService>) -> Routes {
    routes![list_forms, create_form, get_form, update_form, delete_form].with_state(service)
}

/// Phiên bản dạng chuỗi (`ETag` không dấu ngoặc kép).
pub(crate) fn version_string(version: Timestamp) -> String {
    autoxide_kernel::version::etag(version).trim_matches('"').to_owned()
}

/// How many submissions a form has, by status.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CountsResponse {
    new: i64,
    read: i64,
    archived: i64,
    spam: i64,
}

impl From<Counts> for CountsResponse {
    fn from(counts: Counts) -> Self {
        CountsResponse {
            new: counts.new,
            read: counts.read,
            archived: counts.archived,
            spam: counts.spam,
        }
    }
}

/// A website form.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FormResponse {
    id: Uuid,
    /// Name of the form in its public address, unique in the tenant.
    #[schema(example = "contact")]
    key: String,
    #[schema(example = "Contact us")]
    name: String,
    /// Unit of the organization tree the form and its submissions belong to.
    org_id: Uuid,
    /// `open` or `closed` (a closed form takes no submissions; those it has stay).
    #[schema(example = "open")]
    status: String,
    /// Language shown when a text is missing in the language asked for; notification mails use it too.
    #[schema(example = "vi")]
    default_locale: String,
    /// Goes up by one each time what visitors are shown changes (fields, default language, `retention_days`). A submission keeps the one it was sent with.
    #[schema(example = 1)]
    fields_version: i32,
    fields: Vec<Field>,
    /// Websites that may send the form (`Origin` of the page); empty: any.
    allowed_origins: Vec<String>,
    /// Who gets a mail for each new submission; `null` when you may not read submissions (`engage.forms.read`).
    notify_emails: Option<Vec<String>>,
    /// Shown after sending, by language.
    success_message: Texts,
    /// Submissions are deleted for good this many days after they were sent (30 for spam).
    #[schema(example = 365)]
    retention_days: i32,
    /// `null` when you may not read submissions.
    submissions: Option<CountsResponse>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// The `ETag` of the REST responses, without quotes: changes with every change to the form.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<FormView> for FormResponse {
    fn from(view: FormView) -> Self {
        let FormView { form, readable } = view;
        FormResponse {
            id: form.row.id,
            key: form.row.key,
            name: form.row.name,
            org_id: form.row.org_id,
            status: form.row.status,
            default_locale: form.row.default_locale,
            fields_version: form.row.version,
            fields: form.fields,
            allowed_origins: form.allowed_origins,
            notify_emails: readable.map(|_| form.notify_emails),
            success_message: form.success_message,
            retention_days: form.row.retention_days,
            submissions: readable.map(CountsResponse::from),
            created_at: form.row.created_at,
            updated_at: form.row.updated_at,
            version: version_string(form.row.updated_at),
        }
    }
}

/// A new form, open at once.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateFormRequest {
    /// Name in the public address: lower-case letters and digits joined by single `-` or `_`, at most 64 characters.
    /// It cannot change.
    #[schema(example = "contact")]
    key: String,
    /// Name in the admin screens and in the subject of notification mails, 1 to 200 characters.
    #[schema(example = "Contact us")]
    name: String,
    /// Unit of the organization tree. Left out: the only unit where you may manage forms (the tenant's root when you
    /// may everywhere); `org_required` when you work in several.
    org_id: Option<Uuid>,
    /// Language code (BCP 47) every text must have.
    #[schema(example = "vi")]
    default_locale: String,
    /// 1 to 50 fields. A form that asks for anything but choices (`select`, `multi_select`) needs a required `consent`
    /// field with purpose `processing`. No field can have a default value.
    fields: Vec<Field>,
    /// Websites that may send the form, such as `https://www.example.com`, at most 20; left out or empty: any.
    #[serde(default)]
    allowed_origins: Vec<String>,
    /// Who gets a mail with the answers for each new submission, at most 10. Needs `engage.forms.read` too.
    #[serde(default)]
    notify_emails: Vec<String>,
    /// Shown after sending, by language, at most 1,000 characters.
    #[serde(default)]
    success_message: Texts,
    /// Delete submissions for good this many days after they were sent, 1 to 3,650; 365 when left out. Say it in your
    /// consent text.
    retention_days: Option<i32>,
}

/// Changes to a form; omitted fields stay as they are. The key cannot change.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateFormRequest {
    /// New name, same rules as on creation.
    name: Option<String>,
    /// `open` or `closed`.
    status: Option<String>,
    /// New default language; every text must have it.
    default_locale: Option<String>,
    /// The whole new list of fields, same rules as on creation. A change makes a new `fields_version`; submissions
    /// already sent keep showing the fields they were sent with.
    fields: Option<Vec<Field>>,
    /// The whole new list; empty: any website.
    allowed_origins: Option<Vec<String>>,
    /// The whole new list; empty: no mail. Needs `engage.forms.read` too.
    notify_emails: Option<Vec<String>>,
    /// The whole new text, by language; empty: none.
    success_message: Option<Texts>,
    /// A shorter time also applies to submissions already sent and so deletes the older ones for good: it needs
    /// `engage.forms.delete` too, and a person (not an AI agent). A longer time applies only to new submissions.
    retention_days: Option<i32>,
}

impl From<CreateFormRequest> for NewForm {
    fn from(input: CreateFormRequest) -> Self {
        NewForm {
            key: input.key,
            name: input.name,
            org_id: input.org_id,
            default_locale: input.default_locale,
            fields: input.fields,
            allowed_origins: input.allowed_origins,
            notify_emails: input.notify_emails,
            success_message: input.success_message,
            retention_days: input.retention_days.unwrap_or(RETENTION_DEFAULT_DAYS),
        }
    }
}

impl From<UpdateFormRequest> for FormChanges {
    fn from(input: UpdateFormRequest) -> Self {
        FormChanges {
            name: input.name,
            status: input.status,
            default_locale: input.default_locale,
            fields: input.fields,
            allowed_origins: input.allowed_origins,
            notify_emails: input.notify_emails,
            success_message: input.success_message,
            retention_days: input.retention_days,
        }
    }
}

/// List forms
///
/// Requires `engage.forms.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/forms",
    permission = "engage.forms.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of forms, each with how many submissions it has.", body = Page<FormResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_forms(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<FormResponse>, Error> {
    principal.may_attempt(&FORMS_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list_forms(&tenant, &principal, &request).await?.map(FormResponse::from))
}

/// Create a form
///
/// Requires `engage.forms.manage` (and `engage.forms.read` to set `notify_emails`). The form is open at once. Retry
/// safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/forms",
    permission = "engage.forms.manage",
    request_body = CreateFormRequest,
    responses(
        (status = 201, description = "Created.", body = Data<FormResponse>),
        (status = 409, description = "The tenant already has a form with this key; code `engage.form_key_taken`.", body = Problem),
        (status = 422, description = "Values are invalid; every problem is in `errors`.", body = Problem),
    )
)]
async fn create_form(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateFormRequest>,
) -> Result<Created<FormResponse>, Error> {
    principal.may_attempt(&FORMS_MANAGE)?;
    let view = service.create_form(&tenant, &principal, input.into()).await?;
    Ok(Created::new(format!("/engage/forms/{}", view.form.row.id), view.into()))
}

/// Get a form
///
/// Requires `engage.forms.read`. Send the `ETag` back in `If-Match` to change the form.
#[endpoint(
    get,
    path = "/forms/{id}",
    permission = "engage.forms.read",
    params(("id" = Uuid, Path, description = "Id of the form.")),
    responses(
        (status = 200, description = "The form.", body = Data<FormResponse>, etag),
        (status = 404, description = "No form with this id; code `engage.form_not_found`.", body = Problem),
    )
)]
async fn get_form(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<FormResponse>, Error> {
    principal.may_attempt(&FORMS_READ)?;
    Ok(tagged(service.get_form(&tenant, &principal, id).await?))
}

/// Một form kèm `ETag` = phiên bản của nó.
fn tagged(view: FormView) -> Tagged<FormResponse> {
    Tagged { version: view.form.row.updated_at, data: view.into() }
}

/// Change, open or close a form
///
/// Requires `engage.forms.manage` and the `If-Match` header; also `engage.forms.read` to send `notify_emails`, and
/// `engage.forms.delete` to shorten `retention_days`.
#[endpoint(
    patch,
    path = "/forms/{id}",
    permission = "engage.forms.manage",
    params(("id" = Uuid, Path, description = "Id of the form."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the form since: `412`.")),
    request_body = UpdateFormRequest,
    responses(
        (status = 200, description = "The form after the change.", body = Data<FormResponse>, etag),
        (status = 404, description = "No form with this id; code `engage.form_not_found`.", body = Problem),
        (status = 412, description = "The form changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "Values are invalid; every problem is in `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_form(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateFormRequest>,
) -> Result<Tagged<FormResponse>, Error> {
    principal.may_attempt(&FORMS_MANAGE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.update_form(&tenant, &principal, id, input.into(), expected).await?))
}

/// Delete a form with everything sent through it
///
/// Requires `engage.forms.delete` and the `If-Match` header. It cannot be restored; to only stop taking submissions,
/// close the form. A form with many submissions is closed first; if the call stops part-way, read the
/// form again (its `ETag` changed when it was closed) and call it again.
#[endpoint(
    delete,
    path = "/forms/{id}",
    permission = "engage.forms.delete",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the form."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the form since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No form with this id; code `engage.form_not_found`.", body = Problem),
        (status = 412, description = "The form changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_form(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&FORMS_DELETE)?;
    let expected = if_match.required()?;
    service.delete_form(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}
