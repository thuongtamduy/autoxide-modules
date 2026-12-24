//! Tool MCP của file xuất: cùng service, quyền, mã lỗi với REST. Nhập file dùng tool của core (`kernel.create_import`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::export::ExportService;
use super::files::{ExportFilter, ExportKind};
use super::http::ExportResponse;
use crate::permissions::CATALOG_READ;
use crate::tools::{IdInput, invalid};

/// Lớn hơn thì tải qua REST: cả file đi vào ngữ cảnh của agent.
const CONTENT_MAX: i64 = 200 * 1024;

/// A CSV export to start.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct CreateExportInput {
    /// `products`, `categories` or `brands`.
    kind: String,
    /// Only what belongs to exactly this unit.
    org_id: Option<Uuid>,
    /// Only products of this brand.
    brand_id: Option<Uuid>,
    /// Only products of this category or of one below it.
    category_id: Option<Uuid>,
}

/// An export and, when it is ready and small, its file.
#[derive(Debug, Serialize, Schema)]
struct ExportWithFile {
    export: ExportResponse,
    /// The CSV text, once `ready` and at most 200 KiB; larger files are downloaded from
    /// `GET /api/v1/catalog/exports/{id}/file`.
    content: Option<String>,
}

pub(super) fn all(service: &Arc<ExportService>) -> Vec<Tool> {
    let (create, get) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "create_export",
            "Export products, categories or brands as a CSV file, built in the background: read it with `get_export`. The \
             columns are those of the importers of the catalog, so the file can be edited and imported back.",
            move |tenant: TenantContext, principal: Principal, input: CreateExportInput| {
                let service = create.clone();
                async move {
                    let kind = ExportKind::parse(&input.kind).ok_or_else(|| {
                        invalid(FieldError::new(
                            "kind",
                            "invalid",
                            "must be `products`, `categories` or `brands`",
                        ))
                    })?;
                    let filter = ExportFilter {
                        org_id: input.org_id,
                        status: None,
                        brand_id: input.brand_id,
                        category_id: input.category_id,
                    };
                    let export = service.create(&tenant, &principal, kind, &filter).await?;
                    Ok::<_, Error>(ExportResponse::from(export))
                }
            },
        )
        .requires(CATALOG_READ),
        Tool::new(
            "get_export",
            "Get one of your CSV exports: its status and, once `ready` and small, the file.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let export = service.get(&tenant, &principal, input.id).await?;
                    let content = if export.status == "ready" && export.size_bytes <= CONTENT_MAX {
                        let (_, bytes) = service.download(&tenant, &principal, input.id).await?;
                        Some(String::from_utf8(bytes).map_err(Error::internal)?)
                    } else {
                        None
                    };
                    Ok::<_, Error>(ExportWithFile { export: export.into(), content })
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
    ]
}
