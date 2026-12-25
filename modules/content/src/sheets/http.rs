//! Endpoint REST nhập / xuất file, dưới `/api/v1/content`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Download, NoStore, Params, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::export::{BYTES_MAX, EntryExport};
use super::{IMPORT_BYTES_MAX, Imported, Sheets};
use crate::http::Kind;
use crate::permissions::{CONTENT_MANAGE, CONTENT_READ, CONTENT_WRITE, CONTENT_WRITE_OWN};
use crate::publish::{ARCHIVED, DRAFT, PUBLISHED};
use crate::service::EntryKind;
use crate::terms::TermKind;
use crate::terms_http::TermKindParam;

const CSV: &str = "text/csv; charset=utf-8";

pub(super) fn routes(sheets: Arc<Sheets>) -> Routes {
    let imports = routes![import_entries, import_terms].body_limit(IMPORT_BYTES_MAX);
    imports.merge(routes![export_entries, export_terms]).with_state(sheets)
}

/// Status of the entries to export.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
enum StatusParam {
    Draft,
    Published,
    Archived,
}

/// Which posts and pages go in the file.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
struct ExportEntriesQuery {
    /// Only this kind.
    #[param(inline)]
    kind: Option<Kind>,
    /// Only this language.
    locale: Option<String>,
    /// Only entries in this status.
    #[param(inline)]
    status: Option<StatusParam>,
    /// Only what belongs to exactly this unit.
    org_id: Option<Uuid>,
    /// Only those created at or after this moment.
    from: Option<Timestamp>,
    /// Only those created before this moment.
    to: Option<Timestamp>,
}

/// Which categories and tags go in the file.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
struct ExportTermsQuery {
    /// Only this kind.
    #[param(inline)]
    kind: Option<TermKindParam>,
    /// Only what belongs to exactly this unit.
    org_id: Option<Uuid>,
}

/// A CSV file to read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(super) struct ImportContentRequest {
    /// The content of the file, UTF-8: the column names on the first line, separated by `,` or `;`, then at most 500 rows.
    #[schema(example = "slug,title\nspring-sale,Spring sale")]
    pub csv: String,
    /// `true`: check everything and say what would happen, without writing. Default `false`.
    #[serde(default)]
    pub dry_run: bool,
}

/// What reading a file did, or would do.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(super) struct ImportContentResponse {
    /// Rows that made something new.
    added: i64,
    /// Rows that changed something.
    changed: i64,
    /// Rows that say what is there already.
    unchanged: i64,
    /// Nothing was written.
    dry_run: bool,
}

impl ImportContentResponse {
    pub(super) fn of(done: Imported, dry_run: bool) -> Self {
        let Imported { added, changed, unchanged } = done;
        ImportContentResponse { added, changed, unchanged, dry_run }
    }
}

/// Download posts and pages as CSV.
///
/// Requires `content.read`; the file holds the drafts of what you may read. UTF-8 with a byte order mark, comma separated,
/// with the columns `kind`, `locale`, `slug`, `parent`, `title`, `excerpt`, `body` (the JSON document), `categories` and `tags`
/// (keys separated by `|`), `org_id`, `status` and `version`: `POST /content/entries/import` reads it back. A cell that a
/// spreadsheet would run as a formula starts with `'`. At most 5000 rows and 8 MiB. SEO fields, images and authors are not in
/// the file.
#[endpoint(
    get,
    path = "/entries/export",
    permission = "content.read",
    params(ExportEntriesQuery),
    responses(
        (status = 200, description = "The file.", body = String, content_type = "text/csv"),
        (status = 409, description = "Too much for one file: narrow it; code `content.export_too_large`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn export_entries(
    State(sheets): State<Arc<Sheets>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ExportEntriesQuery>,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let filter = EntryExport {
        kind: query.kind.map(EntryKind::from),
        locale: query.locale,
        status: query.status.map(|status| match status {
            StatusParam::Draft => DRAFT,
            StatusParam::Published => PUBLISHED,
            StatusParam::Archived => ARCHIVED,
        }),
        org_id: query.org_id,
        from: query.from,
        to: query.to,
    };
    let file = sheets.export_entries(&tenant, &principal, &filter, BYTES_MAX).await?;
    Ok(NoStore(Download::new(file.into_bytes(), CSV, "content-entries.csv")))
}

/// Read posts and pages from a CSV file.
///
/// Requires `content.write`, or `content.write_own` for what you created yourself. A row is matched by `kind` (default
/// `post`), `locale` (default: the default language) and `slug`: one that is not there becomes a DRAFT, one that is gets the
/// values of the row. An empty cell keeps what is there. `body` is the JSON document of the REST API, or plain text (each line
/// a paragraph). `categories` and `tags` list keys (the slug in the default language, or `en:slug` for one without a name in it)
/// separated by `|`; they show at once on a
/// published entry, which needs `content.publish`. A file never publishes, never changes an address, never moves a page or
/// an entry to another unit; `status` is ignored. With `version`, a row that would overwrite someone's later change is
/// refused.
///
/// Rows may stand in any order. When you split a larger file, keep the row of a parent in the same part as the rows below
/// it, or in an earlier one. The whole file is one step: when a row is wrong nothing is written, and `errors` names each one
/// (`lines.<line of the file>.<column>`). Reading the same file again changes nothing. Texts sent by an AI agent are labelled
/// `ai_generated`.
#[endpoint(
    post,
    path = "/entries/import",
    permission = ["content.write", "content.write_own"],
    request_body = ImportContentRequest,
    responses(
        (status = 200, description = "What was written, or would be.", body = Data<ImportContentResponse>),
        (status = 413, description = "The request is larger than 10 MiB.", body = Problem),
        (status = 422, description = "Rows of the file are wrong; see `errors`. Nothing was written.", body = Problem),
    )
)]
async fn import_entries(
    State(sheets): State<Arc<Sheets>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ImportContentRequest>,
) -> Result<Data<ImportContentResponse>, Error> {
    crate::scope::may_attempt_any(&principal, &[&CONTENT_WRITE, &CONTENT_WRITE_OWN])?;
    let done = sheets.import_entries(&tenant, &principal, &input.csv, input.dry_run).await?;
    Ok(Data { data: ImportContentResponse::of(done, input.dry_run) })
}

/// Download categories and tags as CSV.
///
/// Requires `content.read`. One row for each language, parents before subcategories, with the columns `kind`, `term` (the key:
/// the slug in the default language, or `en:slug` for one without a name in it), `locale`, `name`, `slug`, `description`, `parent` (a key) and `org_id`:
/// `POST /content/terms/import` reads it back. A cell that a spreadsheet would run as a formula starts with `'`. At most 5000
/// rows and 8 MiB.
#[endpoint(
    get,
    path = "/terms/export",
    permission = "content.read",
    params(ExportTermsQuery),
    responses(
        (status = 200, description = "The file.", body = String, content_type = "text/csv"),
        (status = 409, description = "Too much for one file: narrow it; code `content.export_too_large`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn export_terms(
    State(sheets): State<Arc<Sheets>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ExportTermsQuery>,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let kind = query.kind.map(TermKind::from);
    let file = sheets.export_terms(&tenant, &principal, kind, query.org_id, BYTES_MAX).await?;
    Ok(NoStore(Download::new(file.into_bytes(), CSV, "content-terms.csv")))
}

/// Read categories and tags from a CSV file.
///
/// Requires `content.manage`. One row for each language, matched by `kind` (default `category`) and `term` (the slug in the
/// default language): one that is not there is created, one that is gets the values of the row; an empty cell keeps what is
/// there. The texts show at once on the website. A file never deletes, never changes an
/// address and never moves to another unit; `parent` moves a category.
///
/// Rows may stand in any order. When you split a larger file, keep the row of a parent in the same part as the rows below
/// it, or in an earlier one. The whole file is one step: when a row is wrong nothing is written, and `errors` names each one
/// (`lines.<line of the file>.<column>`). Reading the same file again changes nothing.
#[endpoint(
    post,
    path = "/terms/import",
    permission = "content.manage",
    request_body = ImportContentRequest,
    responses(
        (status = 200, description = "What was written, or would be.", body = Data<ImportContentResponse>),
        (status = 413, description = "The request is larger than 10 MiB.", body = Problem),
        (status = 422, description = "Rows of the file are wrong; see `errors`. Nothing was written.", body = Problem),
    )
)]
async fn import_terms(
    State(sheets): State<Arc<Sheets>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ImportContentRequest>,
) -> Result<Data<ImportContentResponse>, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let done = sheets.import_terms(&tenant, &principal, &input.csv, input.dry_run).await?;
    Ok(Data { data: ImportContentResponse::of(done, input.dry_run) })
}
