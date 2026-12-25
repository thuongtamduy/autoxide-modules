//! Tool MCP nhập file: cùng service, permission, giới hạn với REST. Xuất bằng tool của core (`kernel.create_export`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;

use super::Sheets;
use super::http::{ImportContentRequest, ImportContentResponse};
use crate::permissions::{CONTENT_MANAGE, CONTENT_WRITE, CONTENT_WRITE_OWN};

pub(super) fn all(sheets: &Arc<Sheets>) -> Vec<Tool> {
    let (in_entries, in_terms) = (sheets.clone(), sheets.clone());
    vec![
        Tool::new(
            "import_entries",
            "Create draft posts and pages, or change existing ones, from a CSV text of at most 500 rows; columns as in the \
             files of the exporters `content.posts` and `content.pages` (`kernel.create_export`), matched by `kind`, `locale` and `slug`. An empty cell keeps what is there; `body` may be plain \
             text. It never publishes. When a row is wrong nothing is written and `errors` names each \
             `lines.<line>.<column>`. Try with `dry_run` first.",
            move |tenant: TenantContext, principal: Principal, input: ImportContentRequest| {
                let sheets = in_entries.clone();
                // Mục ghi qua MCP mang nhãn `ai_generated` (`ai_label.rs`).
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
            "import_terms",
            "Create or change categories and tags from a CSV text of at most 500 rows; columns as in the files of the \
             exporters `content.categories` and `content.tags` (`kernel.create_export`), matched by `kind` and `term` (the slug in the default language). They show at once on the website. When a row is wrong \
             nothing is written and `errors` names each `lines.<line>.<column>`. Try with `dry_run` first.",
            move |tenant: TenantContext, principal: Principal, input: ImportContentRequest| {
                let sheets = in_terms.clone();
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
