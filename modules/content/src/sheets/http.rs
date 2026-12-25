//! Endpoint REST nhập file, dưới `/api/v1/content`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};

use super::{IMPORT_BYTES_MAX, Imported, Sheets};
use crate::permissions::{CONTENT_MANAGE, CONTENT_WRITE, CONTENT_WRITE_OWN};

pub(super) fn routes(sheets: Arc<Sheets>) -> Routes {
    routes![import_entries, import_terms].body_limit(IMPORT_BYTES_MAX).with_state(sheets)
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

/// Read posts and pages from a CSV file.
///
/// Reads the files of the exporters `content.posts` and `content.pages` (`POST /kernel/exports`), with the same columns.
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

/// Read categories and tags from a CSV file.
///
/// Reads the files of the exporters `content.categories` and `content.tags` (`POST /kernel/exports`), with the same columns.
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
