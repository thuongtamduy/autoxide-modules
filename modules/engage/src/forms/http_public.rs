//! Endpoint công khai của form, cho website: lấy form để vẽ và gửi bài. Không cần đăng nhập.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    ClientInfo, Params, Path, PublicCache, Query, Routes, Schema, State, ValidJson, Validate,
    endpoint,
};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::forms::fields::{ConsentPurpose, Field, FieldKind};
use crate::forms::service::FormService;
use crate::forms::submit::{NewSubmission, PublicForm, Receipt};
use crate::forms::texts::text;

pub(crate) fn routes(service: Arc<FormService>) -> Routes {
    // Trần riêng của thân request: câu trả lời tối đa 64 KiB sau khi đọc, JSON gửi lên dài hơn vì ký tự thoát và khoá trường.
    // Không `no_store`: core sẽ không giữ câu trả lời cho `Idempotency-Key`, bên gọi có danh tính gửi lại thì nhận lỗi. Câu trả lời của
    // `POST` không bị cache và không chứa gì riêng.
    let form = routes![submit_form].body_limit(BODY_MAX);
    form.merge(routes![public_form]).with_state(service)
}

/// Trần thân request của một bài gửi (byte).
const BODY_MAX: usize = 128 * 1024;

/// Language of the form.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicFormQuery {
    /// Language code (BCP 47), such as `vi`. Left out, or a language the form does not have: its default language.
    locale: Option<String>,
}

/// A form for the website to show, in one language. All texts are plain text: escape them.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicFormResponse {
    #[schema(example = "contact")]
    key: String,
    /// `false`: show that the form is closed instead of its fields.
    open: bool,
    /// The language of the texts; send it back with the answers.
    #[schema(example = "vi")]
    locale: String,
    /// Send it back with the answers.
    #[schema(example = 3)]
    fields_version: i32,
    fields: Vec<PublicField>,
    /// How many days submissions are kept, to tell the visitor.
    #[schema(example = 365)]
    retention_days: i32,
}

/// A field to show.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicField {
    /// The key of the answer.
    #[schema(example = "email")]
    key: String,
    #[serde(rename = "type")]
    kind: FieldKind,
    /// `consent`: the whole text the visitor agrees to; show it unticked, never ticked in advance.
    #[schema(example = "Your email")]
    label: String,
    help: Option<String>,
    placeholder: Option<String>,
    required: bool,
    /// Choices of `select` and `multi_select` fields.
    options: Vec<PublicOption>,
    min_length: Option<u32>,
    max_length: Option<u32>,
    min: Option<f64>,
    max: Option<f64>,
    /// Purpose of a `consent` field.
    purpose: Option<ConsentPurpose>,
}

/// A choice to show.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicOption {
    /// What to send.
    #[schema(example = "sales")]
    value: String,
    #[schema(example = "Sales")]
    label: String,
}

impl From<PublicForm> for PublicFormResponse {
    fn from(shown: PublicForm) -> Self {
        let PublicForm { form, locale, open } = shown;
        let default = form.row.default_locale;
        let fields = form.fields.into_iter().map(|field| public_field(field, &locale, &default));
        PublicFormResponse {
            key: form.row.key,
            open,
            fields_version: form.row.version,
            // Form đóng thì không đưa các trường ra nữa.
            fields: if open { fields.collect() } else { Vec::new() },
            retention_days: form.row.retention_days,
            locale,
        }
    }
}

fn public_field(field: Field, locale: &str, default: &str) -> PublicField {
    let shown =
        |texts: &crate::forms::texts::Texts| text(texts, locale, default).map(str::to_owned);
    // Kiểu chữ không khai độ dài thì nói ra độ dài mặc định, để website báo trước khi gửi.
    let max_length = field.max_length.or(field.kind.lengths().map(|(default, _)| default));
    PublicField {
        label: shown(&field.label).unwrap_or_default(),
        help: field.help.as_ref().and_then(shown),
        placeholder: field.placeholder.as_ref().and_then(shown),
        options: field
            .options
            .iter()
            .map(|option| PublicOption {
                value: option.value.clone(),
                label: shown(&option.label).unwrap_or_default(),
            })
            .collect(),
        purpose: field.consent(),
        key: field.key,
        kind: field.kind,
        required: field.required,
        min_length: field.min_length,
        max_length,
        min: field.min,
        max: field.max,
    }
}

/// What a visitor sends.
#[derive(Debug, Deserialize, Validate, Schema)]
#[validate(max_items = 200)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubmitFormRequest {
    /// Answers by field key: a string, a number (`number`), an array of option values (`multi_select`), or `true` for a
    /// ticked `consent` box (send `false` or leave it out when it is not ticked). At most 64 KiB.
    #[schema(value_type = Object, example = json!({"name": "Ada", "email": "ada@example.com", "agree": true}))]
    answers: Map<String, Value>,
    /// The `fields_version` of the form the visitor saw.
    #[schema(example = 3)]
    fields_version: i32,
    /// The `locale` of the form the visitor saw.
    #[schema(example = "vi")]
    #[validate(length(max = 35))]
    locale: String,
    /// Address of the page the form is on. What follows `?` or `#` is not kept.
    #[schema(example = "https://www.example.com/contact")]
    #[validate(length(max = 4096))]
    page_url: Option<String>,
    /// A random id the page makes once for each filled-in form: sending again with the same one (a double click, a lost
    /// connection) stores nothing new.
    submission_key: Option<Uuid>,
    /// Value of an input that the page hides from people; must stay empty. Programs that fill every input give
    /// themselves away.
    #[validate(length(max = 1000))]
    trap: Option<String>,
    /// Token from `GET /api/v1/antispam/token?scope=engage:form`, fetched when the page shows the form. It works for one
    /// submission: get a new one before the visitor sends another. Required unless the caller is signed in or uses an API key.
    #[validate(length(max = 4096))]
    #[schema(write_only)]
    form_token: Option<String>,
    /// Solution of the `challenge` that came with the token, when it was not `null`.
    #[validate(length(max = 8192))]
    #[schema(write_only)]
    challenge: Option<String>,
}

/// The answer after sending a form: the same whether the submission was accepted or held as suspicious.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ReceiptResponse {
    /// The thank-you message of the form in the language shown, plain text; `null` when the form has none.
    #[schema(example = "Thank you!")]
    message: Option<String>,
}

impl From<Receipt> for ReceiptResponse {
    fn from(receipt: Receipt) -> Self {
        ReceiptResponse { message: receipt.message }
    }
}

/// Get a form to show on the website
///
/// No sign-in needed. A closed form answers `open: false` and no fields.
#[endpoint(
    get,
    path = "/public/forms/{key}",
    public,
    params(("key" = String, Path, description = "Key of the form."), PublicFormQuery),
    responses(
        (status = 200, description = "The form in one language.", body = Data<PublicFormResponse>),
        (status = 304, description = "Not changed since the `ETag` sent in `If-None-Match`."),
        (status = 404, description = "No form with this key; code `engage.form_not_found`.", body = Problem),
    )
)]
async fn public_form(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    Path(key): Path<String>,
    Query(query): Query<PublicFormQuery>,
) -> Result<PublicCache<Data<PublicFormResponse>>, Error> {
    let shown = service.public_form(&tenant, &key, query.locale.as_deref()).await?;
    Ok(PublicCache::revalidate(Data { data: shown.into() }))
}

/// Send a form
///
/// No sign-in needed: send the `form_token` of the page. Call it from the visitor's browser: submissions are limited by
/// network address (20 an hour). A server that sends for its visitors uses an API key instead of the token (60 an hour).
/// The answer does not tell whether the submission was held as suspicious.
#[endpoint(
    post,
    path = "/public/forms/{key}/submissions",
    public,
    params(("key" = String, Path, description = "Key of the form.")),
    request_body = SubmitFormRequest,
    responses(
        (status = 200, description = "Received.", body = Data<ReceiptResponse>),
        (status = 400, description = "The form token is missing, wrong, too old or already used for another submission, or the challenge is not solved; code `antispam.token_missing`, `antispam.token_invalid`, `antispam.token_expired`, `engage.form_token_used`, `antispam.challenge_required` or `antispam.challenge_failed`. Get a new token and send again.", body = Problem),
        (status = 403, description = "The page's `Origin` may not send this form; code `engage.form_origin_not_allowed`. Or the website is suspended; code `org_frozen`.", body = Problem),
        (status = 404, description = "No form with this key; code `engage.form_not_found`.", body = Problem),
        (status = 409, description = "The form is closed (`engage.form_closed`), changed since it was shown (`engage.form_changed`: load it again), or forms are off for this website (`engage.forms_disabled`).", body = Problem),
        (status = 413, description = "The request is over 128 KiB.", body = Problem),
        (status = 422, description = "Answers are invalid; every problem is in `errors`, its field `answers.<key>`.", body = Problem),
        (status = 429, description = "Too many submissions from this network address; code `engage.too_many_submissions` (`antispam.rate_limited` for a signed-in caller), wait `Retry-After` seconds.", body = Problem),
    )
)]
async fn submit_form(
    State(service): State<Arc<FormService>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    Path(key): Path<String>,
    ValidJson(input): ValidJson<SubmitFormRequest>,
) -> Result<Data<ReceiptResponse>, Error> {
    let new = NewSubmission {
        answers: input.answers,
        fields_version: input.fields_version,
        locale: input.locale,
        page_url: input.page_url,
        submission_key: input.submission_key,
        trap: input.trap,
        form_token: input.form_token,
        challenge: input.challenge,
    };
    let receipt = service.submit(&tenant, &key, &client, principal.as_ref(), new).await?;
    Ok(Data { data: receipt.into() })
}
