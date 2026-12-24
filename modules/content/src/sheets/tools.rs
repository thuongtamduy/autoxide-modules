//! Tool MCP nhập / xuất file: cùng service, permission, giới hạn với REST; riêng file xuất nhỏ hơn, vì cả file vào ngữ cảnh của agent.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Sheets;
use super::export::EntryExport;
use super::http::{ImportContentRequest, ImportContentResponse};
use crate::ai_label::via_tool;
use crate::permissions::{CONTENT_MANAGE, CONTENT_READ, CONTENT_WRITE, CONTENT_WRITE_OWN};
use crate::publish::{ARCHIVED, DRAFT, PUBLISHED};
use crate::terms_http::kind_named;
use crate::tools::entry_kind;

const CONTENT_MAX: usize = 200 * 1024;

/// Which posts and pages to export.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct ExportEntriesInput {
    /// `post` or `page`; omitted: both.
    kind: Option<String>,
    /// Only this language.
    locale: Option<String>,
    /// `draft`, `published` or `archived`; omitted: all.
    status: Option<String>,
    /// Only what belongs to exactly this unit.
    org_id: Option<Uuid>,
    /// Only those created at or after this moment.
    from: Option<Timestamp>,
    /// Only those created before this moment.
    to: Option<Timestamp>,
}

/// Which categories and tags to export.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct ExportTermsInput {
    /// `category` or `tag`; omitted: both.
    kind: Option<String>,
    /// Only what belongs to exactly this unit.
    org_id: Option<Uuid>,
}

/// A CSV file.
#[derive(Debug, Serialize, Schema)]
struct SheetResponse {
    csv: String,
}

pub(super) fn all(sheets: &Arc<Sheets>) -> Vec<Tool> {
    let (out_entries, in_entries, out_terms, in_terms) =
        (sheets.clone(), sheets.clone(), sheets.clone(), sheets.clone());
    vec![
        Tool::new(
            "export_entries",
            "Get posts and pages (their drafts, with bodies) as one CSV text of at most 200 KiB \
             (`content.export_too_large`: narrow it, or download it from `GET /api/v1/content/entries/export`). \
             `import_entries` reads it back.",
            move |tenant: TenantContext, principal: Principal, input: ExportEntriesInput| {
                let sheets = out_entries.clone();
                async move {
                    let filter = EntryExport {
                        kind: input.kind.as_deref().map(entry_kind).transpose()?,
                        locale: input.locale,
                        status: input.status.as_deref().map(status).transpose()?,
                        org_id: input.org_id,
                        from: input.from,
                        to: input.to,
                    };
                    let csv =
                        sheets.export_entries(&tenant, &principal, &filter, CONTENT_MAX).await?;
                    Ok::<_, Error>(SheetResponse { csv })
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "import_entries",
            "Create draft posts and pages, or change existing ones, from a CSV text of at most 500 rows; columns as in \
             `export_entries`, matched by `kind`, `locale` and `slug`. An empty cell keeps what is there; `body` may be plain \
             text. It never publishes. When a row is wrong nothing is written and `errors` names each \
             `lines.<line>.<column>`. Try with `dry_run` first.",
            move |tenant: TenantContext, principal: Principal, input: ImportContentRequest| {
                let sheets = in_entries.clone();
                // Mục ghi qua MCP mang nhãn `ai_generated` (`ai_label.rs`).
                let principal = via_tool(principal);
                async move {
                    let dry_run = input.dry_run;
                    let done =
                        sheets.import_entries(&tenant, &principal, &input.csv, dry_run).await?;
                    Ok::<_, Error>(ImportContentResponse::of(done, dry_run))
                }
            },
        )
        .idempotent()
        .requires(CONTENT_WRITE)
        .or_requires(CONTENT_WRITE_OWN),
        Tool::new(
            "export_terms",
            "Get categories and tags as one CSV text of at most 200 KiB, one row for each language, parents first. \
             `import_terms` reads it back.",
            move |tenant: TenantContext, principal: Principal, input: ExportTermsInput| {
                let sheets = out_terms.clone();
                async move {
                    let kind = input.kind.as_deref().map(kind_named).transpose()?;
                    let csv = sheets
                        .export_terms(&tenant, &principal, kind, input.org_id, CONTENT_MAX)
                        .await?;
                    Ok::<_, Error>(SheetResponse { csv })
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "import_terms",
            "Create or change categories and tags from a CSV text of at most 500 rows; columns as in `export_terms`, matched \
             by `kind` and `term` (the slug in the default language). They show at once on the website. When a row is wrong \
             nothing is written and `errors` names each `lines.<line>.<column>`. Try with `dry_run` first.",
            move |tenant: TenantContext, principal: Principal, input: ImportContentRequest| {
                let sheets = in_terms.clone();
                let principal = via_tool(principal);
                async move {
                    let dry_run = input.dry_run;
                    let done =
                        sheets.import_terms(&tenant, &principal, &input.csv, dry_run).await?;
                    Ok::<_, Error>(ImportContentResponse::of(done, dry_run))
                }
            },
        )
        .idempotent()
        .requires(CONTENT_MANAGE),
    ]
}

fn status(status: &str) -> Result<&'static str, Error> {
    [DRAFT, PUBLISHED, ARCHIVED].into_iter().find(|known| *known == status).ok_or_else(|| {
        Error::validation(vec![FieldError::new(
            "status",
            "invalid",
            "must be `draft`, `published` or `archived`",
        )])
    })
}
