//! Endpoint REST của file xuất, dưới `/api/v1/catalog/exports`. Nhập file dùng endpoint của core
//! (`/api/v1/kernel/imports`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Download, NoStore, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::Export;
use super::export::ExportService;
use super::files::{ExportFilter, ExportKind};
use crate::permissions::CATALOG_READ;

pub(super) fn routes(service: Arc<ExportService>) -> Routes {
    routes![create_export, list_exports, get_export, download_export].with_state(service)
}

/// What to put in the file.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "lowercase")]
enum KindRequest {
    Products,
    Categories,
    Brands,
}

/// Status of the products to export.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "lowercase")]
enum StatusRequest {
    Draft,
    Active,
    Inactive,
}

/// A CSV export to start.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct CreateExportRequest {
    #[schema(inline)]
    kind: KindRequest,
    /// Only what belongs to exactly this unit.
    org_id: Option<Uuid>,
    /// Only products in this status.
    #[schema(inline)]
    status: Option<StatusRequest>,
    /// Only products of this brand.
    brand_id: Option<Uuid>,
    /// Only products of this category or of one below it.
    category_id: Option<Uuid>,
}

/// A CSV export. Its file is kept for a day.
#[derive(Debug, Serialize, Schema)]
pub(super) struct ExportResponse {
    id: Uuid,
    /// `products`, `categories` or `brands`.
    kind: String,
    /// `queued`, `ready` (download it) or `failed`.
    status: String,
    /// Data rows of the file, once `ready`.
    row_count: i64,
    size_bytes: i64,
    /// Why it failed, e.g. `catalog.export_too_large` or `permission_revoked`.
    error_code: Option<String>,
    created_at: Timestamp,
    finished_at: Option<Timestamp>,
}

impl From<Export> for ExportResponse {
    fn from(row: Export) -> Self {
        ExportResponse {
            id: row.id,
            kind: row.kind,
            status: row.status,
            row_count: row.row_count,
            size_bytes: row.size_bytes,
            error_code: row.error_code,
            created_at: row.created_at,
            finished_at: row.finished_at,
        }
    }
}

/// Export products, categories or brands as CSV.
///
/// Requires `catalog.read`; the file holds what you may read when it is made. It is built in the background: poll
/// `GET /exports/{id}` until `ready`. The columns are those of the importers `catalog.products`, `catalog.categories`
/// and `catalog.brands` (`/api/v1/kernel/imports`), so the file can be edited and imported back. At most 100000 rows
/// and 20 MiB. You keep your last five exports.
#[endpoint(
    post,
    path = "/exports",
    permission = "catalog.read",
    request_body = CreateExportRequest,
    responses(
        (status = 201, description = "Queued.", body = Data<ExportResponse>),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_export(
    State(service): State<Arc<ExportService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateExportRequest>,
) -> Result<Created<ExportResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let kind = match input.kind {
        KindRequest::Products => ExportKind::Products,
        KindRequest::Categories => ExportKind::Categories,
        KindRequest::Brands => ExportKind::Brands,
    };
    let status = input.status.map(|status| match status {
        StatusRequest::Draft => "draft".to_owned(),
        StatusRequest::Active => "active".to_owned(),
        StatusRequest::Inactive => "inactive".to_owned(),
    });
    let filter = ExportFilter {
        org_id: input.org_id,
        status,
        brand_id: input.brand_id,
        category_id: input.category_id,
    };
    let export = service.create(&tenant, &principal, kind, &filter).await?;
    Ok(Created::new(format!("/catalog/exports/{}", export.id), export.into()))
}

/// List your exports.
///
/// Requires `catalog.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/exports",
    permission = "catalog.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of your exports.", body = Page<ExportResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_exports(
    State(service): State<Arc<ExportService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<ExportResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list(&tenant, &principal, &request).await?.map(ExportResponse::from))
}

/// Get one of your exports.
///
/// Requires `catalog.read`.
#[endpoint(
    get,
    path = "/exports/{id}",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the export.")),
    responses(
        (status = 200, description = "The export.", body = Data<ExportResponse>),
        (status = 404, description = "You have no export with this id; code `catalog.export_not_found`.", body = Problem),
    )
)]
async fn get_export(
    State(service): State<Arc<ExportService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ExportResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    Ok(Data { data: service.get(&tenant, &principal, id).await?.into() })
}

/// Download the file of an export.
///
/// Requires `catalog.read` at every unit the file holds data of. UTF-8 with a byte order mark, comma separated; a cell
/// that a spreadsheet would run as a formula starts with `'`.
#[endpoint(
    get,
    path = "/exports/{id}/file",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the export.")),
    responses(
        (status = 200, description = "The file, UTF-8.", body = String, content_type = "text/csv"),
        (status = 404, description = "You have no export with this id, or you may no longer read its data; code `catalog.export_not_found`.", body = Problem),
        (status = 409, description = "Not ready, or it failed; code `catalog.export_not_ready`.", body = Problem),
    )
)]
async fn download_export(
    State(service): State<Arc<ExportService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let (kind, content) = service.download(&tenant, &principal, id).await?;
    let file = Download::new(content, "text/csv; charset=utf-8", format!("catalog-{kind}.csv"));
    Ok(NoStore(file))
}
