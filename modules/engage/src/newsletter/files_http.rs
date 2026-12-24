//! Endpoint xuất / nhập file CSV của một danh sách bản tin. Logic ở `files.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Download, NoStore, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::files::{ExportFilter, ImportFile};
use super::http::ImportResponse;
use super::service::NewsletterService;
use crate::permissions::{NEWSLETTER_EXPORT, NEWSLETTER_MANAGE};

pub(crate) fn routes(service: Arc<NewsletterService>) -> Routes {
    routes![export_subscribers, import_subscriber_file].with_state(service)
}

/// Which subscriptions go in the file.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportQuery {
    /// Only `pending`, `subscribed` or `unsubscribed` ones.
    status: Option<String>,
    /// Only those made at or after this moment.
    from: Option<Timestamp>,
    /// Only those made before this moment.
    to: Option<Timestamp>,
}

/// Export the subscribers of a list as CSV
///
/// Requires `engage.newsletter.export`. One row for each subscription, oldest first, with the proof of consent: the words the
/// person agreed to, where and when. Cells a spreadsheet would run as a formula start with `'`. At most 20,000 subscriptions or
/// 8 MiB in one file. The export is recorded in the audit log.
#[endpoint(
    get,
    path = "/newsletter/lists/{id}/subscribers/export",
    permission = "engage.newsletter.export",
    params(("id" = Uuid, Path, description = "Id of the list."), ExportQuery),
    responses(
        (status = 200, description = "The file, UTF-8.", body = String, content_type = "text/csv"),
        (status = 404, description = "No list with this id; code `engage.newsletter_list_not_found`.", body = Problem),
        (status = 409, description = "Too many subscriptions for one file: narrow it with `from` and `to`; code `engage.newsletter_export_too_large`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn export_subscribers(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<ExportQuery>,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&NEWSLETTER_EXPORT)?;
    let filter = ExportFilter { status: query.status, from: query.from, to: query.to };
    let (key, file) = service.export_subscribers(&tenant, &principal, id, &filter).await?;
    let name = format!("newsletter-{key}.csv");
    Ok(NoStore(Download::new(file, "text/csv; charset=utf-8", name)))
}

/// A CSV file of people to add to a list, who agreed somewhere else.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportFileRequest {
    /// The content of the file: separated by commas or semicolons, the column names on the first line (`email`, and any of `name`,
    /// `locale`), 1 to 5000 people.
    #[schema(example = "email,name\nada@example.com,Ada")]
    csv: String,
    /// Where and how they agreed, 1 to 300 characters. It is kept as proof.
    #[schema(example = "Paper form at the Da Nang shop, box 'weekly news' ticked")]
    consent_source: String,
    /// The words they agreed to, 1 to 2000 characters.
    consent_text: String,
    /// When they agreed (the latest of them).
    consented_at: Timestamp,
    /// `true`: only say what would happen. Default `false`.
    dry_run: Option<bool>,
}

/// Import people who already agreed from a CSV file.
///
/// Requires `engage.newsletter.manage`. The rules are those of `POST /newsletter/lists/{id}/import`: only for people who agreed,
/// before, to receive these mails, and what you write here is the proof. People who refused before are left out. When a line is
/// wrong nobody is added, and `errors` names each one (`lines.<line of the file>.<column>`). Sending the same file again adds
/// nobody twice. For an AI agent a person has to approve it, with at most about 400 people at once; the request for approval keeps
/// the addresses for up to 31 days.
#[endpoint(
    post,
    path = "/newsletter/lists/{id}/import-file",
    permission = "engage.newsletter.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the list.")),
    request_body = ImportFileRequest,
    responses(
        (status = 200, description = "How many people were added and left out, or would be.", body = Data<ImportResponse>),
        (status = 404, description = "No list with this id; code `engage.newsletter_list_not_found`.", body = Problem),
        (status = 422, description = "Lines of the file, or the proof, are wrong; see `errors`. Nobody was added.", body = Problem),
    )
)]
async fn import_subscriber_file(
    State(service): State<Arc<NewsletterService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ImportFileRequest>,
) -> Result<Data<ImportResponse>, Error> {
    principal.may_attempt(&NEWSLETTER_MANAGE)?;
    let file = ImportFile {
        csv: input.csv,
        consent_source: input.consent_source,
        consent_text: input.consent_text,
        consented_at: input.consented_at,
        dry_run: input.dry_run.unwrap_or(false),
    };
    Ok(Data { data: service.import_subscriber_file(&tenant, &principal, id, file).await?.into() })
}
